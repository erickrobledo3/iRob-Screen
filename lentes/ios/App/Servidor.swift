import Foundation
import Network

struct Fallo: LocalizedError {
  let texto: String
  init(_ texto: String) { self.texto = texto }
  var errorDescription: String? { texto }
}

/// Servidor HTTP mínimo que sirve el panel al PC.
///
/// - `GET /`        la página (sin PIN: no contiene nada privado)
/// - `GET /flujo`   mensajes binarios sin fin: 1 byte de tipo, 4 de longitud (big endian) y el contenido
/// - `POST /orden`  JSON con una orden
/// - `POST /audio`  un archivo de audio para reproducir en los lentes
///
/// Todo menos la página exige el PIN en la cabecera `X-PIN`. Al ser una cabecera propia, otra web abierta en el
/// PC tampoco puede mandar órdenes.
final class Servidor: @unchecked Sendable {
  enum Tipo: String {
    case video = "J", audio = "A", estado = "S", foto = "P", evento = "E"
  }

  private final class Cliente {
    let conexion: NWConnection
    var pendientes = 0
    init(_ conexion: NWConnection) { self.conexion = conexion }
  }

  private struct Peticion {
    let metodo: String
    let ruta: String
    let cabeceras: [String: String]
    let cuerpo: Data
  }

  static let puerto: UInt16 = 8080
  private static let maximoCuerpo = 40_000_000

  var alOrdenar: (@Sendable ([String: Any]) async throws -> Void)?
  var alRecibirAudio: (@Sendable (Data) async throws -> Void)?
  var alConectar: (@Sendable () -> Void)?

  private let cola = DispatchQueue(label: "servidor")
  private let pagina: Data
  private var oyente: NWListener?
  private var clientes: [ObjectIdentifier: Cliente] = [:]
  private var pin: String
  private var fallos = 0
  private var bloqueadoHasta = Date.distantPast

  init(pin: String) {
    self.pin = pin
    let url = Bundle.main.url(forResource: "index", withExtension: "html")
    pagina = url.flatMap { try? Data(contentsOf: $0) } ?? Data("Falta la página".utf8)
  }

  var espectadores: Int { cola.sync { clientes.count } }

  /// Cambia el PIN y desconecta a quien estuviera viendo.
  func cambiarPin(_ nuevo: String) {
    cola.async {
      self.pin = nuevo
      self.clientes.values.forEach { $0.conexion.cancel() }
      self.clientes.removeAll()
    }
  }

  func iniciar(alFallar: @escaping @Sendable (String?) -> Void) {
    cola.async {
      guard self.oyente == nil else { return }
      do {
        let opciones = NWParameters.tcp
        opciones.allowLocalEndpointReuse = true
        (opciones.defaultProtocolStack.transportProtocol as? NWProtocolTCP.Options)?.noDelay = true
        let oyente = try NWListener(using: opciones, on: NWEndpoint.Port(rawValue: Self.puerto)!)
        oyente.newConnectionHandler = { [weak self] in self?.aceptar($0) }
        oyente.stateUpdateHandler = { [weak self] estado in
          switch estado {
          case .ready: alFallar(nil)
          case .failed(let error):
            self?.oyente?.cancel()
            self?.oyente = nil
            alFallar("El servidor se detuvo: \(error.localizedDescription)")
          default: break
          }
        }
        self.oyente = oyente
        oyente.start(queue: self.cola)
      } catch {
        alFallar("No se pudo abrir el puerto \(Self.puerto): \(error.localizedDescription)")
      }
    }
  }

  func detener() {
    cola.async {
      self.oyente?.cancel()
      self.oyente = nil
      self.clientes.values.forEach { $0.conexion.cancel() }
      self.clientes.removeAll()
    }
  }

  func difundir(_ tipo: Tipo, _ contenido: Data) {
    cola.async {
      guard !self.clientes.isEmpty else { return }
      let mensaje = Self.empaquetar(tipo, contenido)
      // Con la red lenta se tiran imágenes en vez de acumular retraso.
      let limite = switch tipo {
      case .video: 2
      case .audio: 25
      default: 200
      }
      for cliente in self.clientes.values where cliente.pendientes <= limite {
        cliente.pendientes += 1
        cliente.conexion.send(content: mensaje, completion: .contentProcessed { _ in cliente.pendientes -= 1 })
      }
    }
  }

  func difundir(_ tipo: Tipo, json: [String: Any]) {
    if let datos = try? JSONSerialization.data(withJSONObject: json, options: .sortedKeys) { difundir(tipo, datos) }
  }

  static func empaquetar(_ tipo: Tipo, _ contenido: Data) -> Data {
    var mensaje = Data(tipo.rawValue.utf8)
    withUnsafeBytes(of: UInt32(contenido.count).bigEndian) { mensaje.append(contentsOf: $0) }
    mensaje.append(contenido)
    return mensaje
  }

  // MARK: - Conexiones (siempre en `cola`)

  private func aceptar(_ conexion: NWConnection) {
    conexion.stateUpdateHandler = { [weak self] estado in
      switch estado {
      case .failed, .cancelled:
        self?.clientes[ObjectIdentifier(conexion)] = nil
        conexion.stateUpdateHandler = nil
      default: break
      }
    }
    conexion.start(queue: cola)
    leer(conexion, Data())
    cola.asyncAfter(deadline: .now() + 180) { [weak self] in
      // Corta las conexiones que nunca llegaron a ser un flujo.
      if self?.clientes[ObjectIdentifier(conexion)] == nil { conexion.cancel() }
    }
  }

  private func leer(_ conexion: NWConnection, _ acumulado: Data) {
    conexion.receive(minimumIncompleteLength: 1, maximumLength: 262_144) { [weak self] datos, _, fin, error in
      guard let self else { return }
      var todo = acumulado
      if let datos { todo.append(datos) }
      guard let corte = todo.range(of: Data("\r\n\r\n".utf8)) else {
        if fin || error != nil || todo.count > 16_384 { conexion.cancel() } else { self.leer(conexion, todo) }
        return
      }
      guard let (metodo, ruta, cabeceras) = Self.analizar(todo[..<corte.lowerBound]) else {
        return self.responder(conexion, 400, ["ok": false, "error": "Petición no válida"])
      }
      // El PIN se comprueba antes de aceptar el cuerpo.
      let esPagina = metodo == "GET" && (ruta == "/" || ruta == "/index.html")
      if !esPagina, let (codigo, texto) = self.rechazo(cabeceras["x-pin"]) {
        return self.responder(conexion, codigo, ["ok": false, "error": texto])
      }
      let largo = Int(cabeceras["content-length"] ?? "0") ?? -1
      guard (0...Self.maximoCuerpo).contains(largo) else {
        return self.responder(conexion, 413, ["ok": false, "error": "El archivo es demasiado grande (máximo 40 MB)"])
      }
      let cuerpo = todo[corte.upperBound...]
      self.leerCuerpo(conexion, Data(cuerpo), largo) {
        self.atender(conexion, Peticion(metodo: metodo, ruta: ruta, cabeceras: cabeceras, cuerpo: $0))
      }
    }
  }

  private func leerCuerpo(_ conexion: NWConnection, _ cuerpo: Data, _ largo: Int, _ listo: @escaping (Data) -> Void) {
    if cuerpo.count >= largo { return listo(cuerpo.prefix(largo)) }
    conexion.receive(minimumIncompleteLength: 1, maximumLength: 1_048_576) { [weak self] datos, _, fin, error in
      guard let datos, error == nil else { return conexion.cancel() }
      var todo = cuerpo
      todo.append(datos)
      if fin && todo.count < largo { return conexion.cancel() }
      self?.leerCuerpo(conexion, todo, largo, listo)
    }
  }

  private static func analizar(_ datos: Data) -> (String, String, [String: String])? {
    guard let texto = String(data: datos, encoding: .utf8) else { return nil }
    let lineas = texto.components(separatedBy: "\r\n")
    let primera = lineas[0].split(separator: " ")
    guard primera.count == 3 else { return nil }
    var cabeceras: [String: String] = [:]
    for linea in lineas.dropFirst() {
      guard let dos = linea.firstIndex(of: ":") else { continue }
      cabeceras[linea[..<dos].lowercased()] = linea[linea.index(after: dos)...].trimmingCharacters(in: .whitespaces)
    }
    let ruta = primera[1].split(separator: "?", omittingEmptySubsequences: false)[0]
    return (String(primera[0]), String(ruta), cabeceras)
  }

  private func rechazo(_ recibido: String?) -> (Int, String)? {
    if Date() < bloqueadoHasta { return (429, "Demasiados intentos. Espera 30 segundos.") }
    if recibido == pin {
      fallos = 0
      return nil
    }
    fallos += 1
    if fallos >= 5 {
      fallos = 0
      bloqueadoHasta = Date().addingTimeInterval(30)
    }
    return (401, "PIN incorrecto")
  }

  private func atender(_ conexion: NWConnection, _ peticion: Peticion) {
    switch (peticion.metodo, peticion.ruta) {
    case ("GET", "/"), ("GET", "/index.html"):
      enviar(conexion, 200, "text/html; charset=utf-8", pagina)
    case ("GET", "/flujo"):
      let cabecera = "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nCache-Control: no-store\r\n"
        + "Connection: close\r\n\r\n"
      clientes[ObjectIdentifier(conexion)] = Cliente(conexion)
      conexion.send(content: Data(cabecera.utf8), completion: .contentProcessed { _ in })
      vigilar(conexion)
      alConectar?()
    case ("POST", "/orden"):
      guard let orden = try? JSONSerialization.jsonObject(with: peticion.cuerpo) as? [String: Any] else {
        return responder(conexion, 400, ["ok": false, "error": "Orden no válida"])
      }
      let hacer = alOrdenar
      ejecutar(conexion) { try await hacer?(orden) }
    case ("POST", "/audio"):
      let hacer = alRecibirAudio
      ejecutar(conexion) { try await hacer?(peticion.cuerpo) }
    default:
      responder(conexion, 404, ["ok": false, "error": "No existe"])
    }
  }

  private func ejecutar(_ conexion: NWConnection, _ trabajo: @escaping () async throws -> Void) {
    Task {
      var respuesta: [String: Any] = ["ok": true]
      do { try await trabajo() } catch { respuesta = ["ok": false, "error": error.localizedDescription] }
      let texto = respuesta["error"] as? String
      self.cola.async {
        self.responder(conexion, 200, texto.map { ["ok": false, "error": $0] } ?? ["ok": true])
      }
    }
  }

  /// En un flujo el PC no manda nada más: leer sirve para enterarse de que se fue.
  private func vigilar(_ conexion: NWConnection) {
    conexion.receive(minimumIncompleteLength: 1, maximumLength: 1024) { [weak self] _, _, fin, error in
      if fin || error != nil { conexion.cancel() } else { self?.vigilar(conexion) }
    }
  }

  private func responder(_ conexion: NWConnection, _ codigo: Int, _ json: [String: Any]) {
    let datos = (try? JSONSerialization.data(withJSONObject: json)) ?? Data()
    enviar(conexion, codigo, "application/json; charset=utf-8", datos)
  }

  private func enviar(_ conexion: NWConnection, _ codigo: Int, _ tipo: String, _ cuerpo: Data) {
    let cabecera = "HTTP/1.1 \(codigo) \(codigo == 200 ? "OK" : "Error")\r\nContent-Type: \(tipo)\r\n"
      + "Content-Length: \(cuerpo.count)\r\nCache-Control: no-store\r\nX-Content-Type-Options: nosniff\r\n"
      + "X-Frame-Options: DENY\r\nConnection: close\r\n\r\n"
    conexion.send(
      content: Data(cabecera.utf8) + cuerpo, contentContext: .finalMessage, isComplete: true,
      completion: .contentProcessed { [weak self] _ in
        // Un margen para que el PC lea la respuesta aunque aún estuviera mandando datos.
        self?.cola.asyncAfter(deadline: .now() + 1) { conexion.cancel() }
      })
  }

  /// Dirección del iPhone en la red Wi-Fi o en su propio punto de acceso.
  static func direccion() -> String? {
    var lista: UnsafeMutablePointer<ifaddrs>?
    guard getifaddrs(&lista) == 0 else { return nil }
    defer { freeifaddrs(lista) }
    var halladas: [String: String] = [:]
    var siguiente = lista
    while let interfaz = siguiente?.pointee {
      siguiente = interfaz.ifa_next
      guard let direccion = interfaz.ifa_addr, direccion.pointee.sa_family == UInt8(AF_INET) else { continue }
      var texto = [CChar](repeating: 0, count: Int(NI_MAXHOST))
      getnameinfo(
        direccion, socklen_t(direccion.pointee.sa_len), &texto, socklen_t(texto.count), nil, 0, NI_NUMERICHOST)
      halladas[String(cString: interfaz.ifa_name)] = String(cString: texto)
    }
    return halladas["en0"] ?? halladas["bridge100"]
  }
}
