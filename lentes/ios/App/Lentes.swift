import AVFoundation
import MWDATCamera
import MWDATCore
import MWDATInputs
import MWDATMotion
import MWDATSpeech
import SwiftUI

/// Une los lentes con el panel del PC: recibe órdenes, controla el SDK de Meta y difunde lo que llega.
@MainActor
final class Lentes: ObservableObject {
  static let compartido = Lentes()

  @Published private(set) var registro = RegistrationState.unavailable
  @Published private(set) var sesionEstado = DeviceSessionState.stopped
  @Published private(set) var videoEstado = StreamState.stopped
  @Published private(set) var imagen: UIImage?
  @Published private(set) var pin: String
  @Published private(set) var direccion: String?
  @Published private(set) var espectadores = 0
  @Published private(set) var falloServidor: String?
  @Published var aviso: String?

  let servidor: Servidor
  private let sonido = Sonido()
  private let conversor = Imagen()

  private var sesion: DeviceSession?
  private var camara: MWDATCamera.Camera?
  private var movimiento: Motion?
  private var transcripcion: Speech?
  private var toques: Inputs?
  private var calidad = "media"
  private var fps: UInt = 24
  private var ahorro = false
  /// Desde cuándo está la cámara encendida sin que mire ningún PC.
  private var sinMirar: Date?
  var esperaAhorro: TimeInterval = 60
  private var ocupado = false
  private var ultimoFallo: String?

  private let fichasSesion = ListenerTokenBag()
  private let fichasVideo = ListenerTokenBag()
  private let fichasExtra = ListenerTokenBag()
  private var lecturas: [Task<Void, Never>] = []
  private var ultimoEstado = Data()

  private init() {
    let guardado = UserDefaults.standard.string(forKey: "pin") ?? Self.nuevoPin()
    UserDefaults.standard.set(guardado, forKey: "pin")
    pin = guardado
    servidor = Servidor(pin: guardado)

    let servidor = servidor
    conversor.alTener = { [weak self] jpeg in
      servidor.difundir(.video, jpeg)
      let vista = UIImage(data: jpeg)
      Task { @MainActor in
        guard let self, self.camara != nil else { return }
        self.imagen = vista
      }
    }
    sonido.alOir = { servidor.difundir(.audio, $0) }
    sonido.alPerder = { [weak self] in
      Task { @MainActor in self?.anunciar("Se perdió el micrófono de los lentes") }
    }
    servidor.alOrdenar = { [weak self] orden in try await self?.ordenar(orden) }
    servidor.alRecibirAudio = { [weak self] datos in
      try await MainActor.run { try self?.sonido.reproducir(datos) }
    }
    servidor.alConectar = { [weak self] in
      Task { @MainActor in self?.difundirEstado(siempre: true) }
    }
    encenderServidor()

    Task { [weak self] in
      for await estado in Wearables.shared.registrationStateStream() { self?.registro = estado }
    }
    Task { [weak self] in
      while let self {
        self.difundirEstado()
        self.vigilarAhorro()
        try? await Task.sleep(nanoseconds: 1_000_000_000)
      }
    }
  }

  // MARK: - Servidor

  func encenderServidor() {
    servidor.iniciar { [weak self] fallo in
      Task { @MainActor in self?.falloServidor = fallo }
    }
  }

  func cambiarPin() {
    pin = Self.nuevoPin()
    UserDefaults.standard.set(pin, forKey: "pin")
    servidor.cambiarPin(pin)
  }

  private static func nuevoPin() -> String { String(format: "%06d", Int.random(in: 0...999_999)) }

  // MARK: - Órdenes (las del PC y las de la pantalla del iPhone)

  func ordenar(_ orden: [String: Any]) async throws {
    let activar = orden["activar"] as? Bool ?? true
    switch orden["accion"] as? String {
    case "conectar": try await conectar()
    case "desconectar": try await Wearables.shared.startUnregistration()
    case "video":
      if let nueva = orden["calidad"] as? String, ["baja", "media", "alta"].contains(nueva) { calidad = nueva }
      if let nuevos = orden["fps"] as? Int, [2, 7, 15, 24, 30].contains(nuevos) { fps = UInt(nuevos) }
      try await enExclusiva { activar ? try await self.empezarVideo() : try await self.pararVideo() }
    case "ahorro":
      ahorro = activar
      sinMirar = nil
      // Una cámara ya encendida se reabre con los ajustes nuevos.
      if camara != nil { try await enExclusiva { try await self.empezarVideo() } }
    case "foto":
      guard let camara, videoEstado == .streaming else { throw Fallo("Inicia el video antes de tomar una foto") }
      guard camara.stream.capturePhoto(format: .jpeg) else { throw Fallo("Los lentes no pudieron tomar la foto") }
    case "pausar": sesion?.pause()
    case "reanudar": sesion?.resume()
    case "terminar": terminar()
    case "microfono": activar ? try await sonido.abrirMicrofono() : sonido.cerrarMicrofono()
    case "hablar":
      guard let texto = orden["texto"] as? String, !texto.isEmpty else { throw Fallo("Escribe algo para decir") }
      try sonido.hablar(
        String(texto.prefix(2000)), idioma: orden["idioma"] as? String ?? "es-MX",
        velocidad: (orden["velocidad"] as? NSNumber)?.floatValue ?? AVSpeechUtteranceDefaultSpeechRate)
    case "callar": sonido.callar()
    case "movimiento": try await enExclusiva { try await self.cambiarMovimiento(activar) }
    case "transcripcion": try await enExclusiva { try await self.cambiarTranscripcion(activar) }
    case "toques": try await enExclusiva { try await self.cambiarToques(activar) }
    case "actualizar_app": try await Wearables.shared.openDATGlassesAppUpdate()
    case "actualizar_lentes": try await Wearables.shared.openFirmwareUpdate()
    default: throw Fallo("Orden desconocida")
    }
    difundirEstado()
  }

  /// Para los botones del iPhone: el fallo se enseña en pantalla.
  func intentar(_ orden: [String: Any]) {
    Task {
      do { try await ordenar(orden) } catch { aviso = error.localizedDescription }
    }
  }

  private func conectar() async throws {
    guard registro != .registered else { throw Fallo("La app ya está conectada con Meta AI") }
    try await Wearables.shared.startRegistration()
  }

  private func enExclusiva(_ trabajo: () async throws -> Void) async throws {
    guard !ocupado else { throw Fallo("Espera a que termine la orden anterior") }
    ocupado = true
    defer { ocupado = false }
    try await trabajo()
  }

  // MARK: - Sesión

  private func sesionLista() async throws -> DeviceSession {
    guard registro == .registered else { throw Fallo("Primero conecta la app con Meta AI, desde el iPhone") }
    if let sesion {
      if sesion.state == .started { return sesion }
      if sesion.state == .paused { throw Fallo("Los lentes están en pausa. Pulsa Reanudar.") }
      sesion.stop()
      _ = await esperar(5) { sesion.state == .stopped }
      limpiarSesion()
    }

    ultimoFallo = nil
    // El selector tarda un momento en encontrar los lentes; sin esperarlo, el SDK dice que no hay ninguno.
    let selector = AutoDeviceSelector(wearables: Wearables.shared)
    guard await esperar(10, { selector.activeDevice != nil }) else {
      throw Fallo("No encuentro los lentes. Ábrelos, póntelos y comprueba que salen conectados en la app Meta AI.")
    }
    let nueva = try Wearables.shared.createSession(deviceSelector: selector)
    sesion = nueva
    nueva.statePublisher.listen { [weak self] estado in
      Task { @MainActor in self?.cambioSesion(nueva, estado) }
    }.store(in: fichasSesion)
    nueva.errorPublisher.listen { [weak self] error in
      Task { @MainActor in
        self?.ultimoFallo = error.localizedDescription
        self?.anunciar(error.localizedDescription)
      }
    }.store(in: fichasSesion)
    do { try nueva.start() } catch {
      limpiarSesion()
      throw error
    }
    let empezo = await esperar(40) { nueva.state == .started || nueva.state == .stopped }
    guard empezo, nueva.state == .started else {
      nueva.stop()
      throw Fallo(ultimoFallo ?? "Los lentes no respondieron. Póntelos, con las patillas abiertas, y prueba otra vez.")
    }
    return nueva
  }

  private func cambioSesion(_ de: DeviceSession, _ estado: DeviceSessionState) {
    guard de === sesion else { return }
    sesionEstado = estado
    if estado == .stopped { limpiarSesion() }
    difundirEstado()
  }

  private func terminar() {
    guard let sesion else { return }
    sesion.stop()
  }

  private func limpiarSesion() {
    limpiarVideo()
    fichasSesion.clear()
    fichasExtra.clear()
    lecturas.forEach { $0.cancel() }
    lecturas = []
    movimiento = nil
    transcripcion = nil
    toques = nil
    sesion = nil
    sesionEstado = .stopped
  }

  private func permiso(_ permiso: Permission) async throws {
    if try await Wearables.shared.checkPermissionStatus(permiso) == .granted { return }
    anunciar("Acepta el permiso en la app Meta AI del iPhone")
    guard try await Wearables.shared.requestPermission(permiso) == .granted else {
      throw Fallo("No diste el permiso en Meta AI")
    }
  }

  // MARK: - Video y fotos

  private func empezarVideo() async throws {
    let sesion = try await sesionLista()
    try await permiso(.camera)
    try await pararVideo()

    let resolucion: StreamingResolution = ahorro ? .low : ["baja": .low, "alta": .high][calidad] ?? .medium
    let ajustes = StreamConfiguration(videoCodec: .raw, resolution: resolucion, frameRate: ahorro ? 7 : fps)
    guard let nueva = try sesion.addCamera(config: ajustes) else { throw Fallo("No se pudo abrir la cámara") }
    camara = nueva

    let conversor = conversor
    let servidor = servidor
    nueva.stream.videoFramePublisher.listen { conversor.recibir($0.sampleBuffer) }.store(in: fichasVideo)
    nueva.stream.photoDataPublisher.listen { servidor.difundir(.foto, $0.data) }.store(in: fichasVideo)
    nueva.stream.errorPublisher.listen { [weak self] error in
      Task { @MainActor in self?.anunciar(error.localizedDescription) }
    }.store(in: fichasVideo)
    nueva.stream.statePublisher.listen { [weak self] estado in
      Task { @MainActor in self?.cambioVideo(nueva, estado) }
    }.store(in: fichasVideo)
    videoEstado = .starting
    nueva.stream.start()
  }

  /// Con el ahorro activado, cierra la sesión si nadie mira: la cámara es lo que más gasta.
  private func vigilarAhorro() {
    guard ahorro, camara != nil, servidor.espectadores == 0 else {
      sinMirar = nil
      return
    }
    let desde = sinMirar ?? Date()
    sinMirar = desde
    if Date().timeIntervalSince(desde) >= esperaAhorro { terminar() }
  }

  private func cambioVideo(_ de: MWDATCamera.Camera, _ estado: StreamState) {
    guard de === camara else { return }
    // Al suscribirse llega el estado inicial, que también es "parado".
    if estado == .stopped && videoEstado == .starting { return }
    videoEstado = estado
    if estado == .stopped {
      de.stop()
      limpiarVideo()
    }
    difundirEstado()
  }

  private func pararVideo() async throws {
    guard let anterior = camara else { return }
    anterior.stop()
    limpiarVideo()
    guard await esperar(8, { anterior.state == .stopped }) else { throw Fallo("La cámara tarda en cerrarse. Prueba otra vez.") }
  }

  private func limpiarVideo() {
    fichasVideo.clear()
    camara = nil
    imagen = nil
    videoEstado = .stopped
  }

  // MARK: - Funciones experimentales del SDK

  private func cambiarMovimiento(_ activar: Bool) async throws {
    guard activar != (movimiento != nil) else { return }
    guard activar else {
      movimiento?.stop()
      movimiento = nil
      try sesion?.removeMotion()
      return
    }
    guard let nuevo = try await sesionLista().addMotion(configuration: MotionConfiguration(samplingRate: .hz10)) else {
      throw Fallo("Estos lentes no dan datos de movimiento")
    }
    movimiento = nuevo
    nuevo.errorPublisher.listen { [weak self] error in
      Task { @MainActor in self?.anunciar("Movimiento: \(error.localizedDescription)") }
    }.store(in: fichasExtra)
    let servidor = servidor
    lecturas.append(
      Task.detached {
        for await dato in nuevo.samples {
          var json: [String: Any] = ["tipo": "movimiento"]
          if let q = dato.orientation { json["orientacion"] = [q.x, q.y, q.z, q.w].map(Double.init) }
          if let a = dato.accelerometer { json["aceleracion"] = [a.x, a.y, a.z].map(Double.init) }
          if let g = dato.gyroscope { json["giro"] = [g.x, g.y, g.z].map(Double.init) }
          servidor.difundir(.evento, json: json)
        }
      })
    nuevo.start()
  }

  private func cambiarTranscripcion(_ activar: Bool) async throws {
    guard activar != (transcripcion != nil) else { return }
    guard activar else {
      transcripcion?.stop()
      transcripcion = nil
      try sesion?.removeSpeech()
      return
    }
    let sesion = try await sesionLista()
    try await permiso(.microphone)
    guard let nueva = try sesion.addSpeech() else { throw Fallo("Estos lentes no transcriben voz") }
    transcripcion = nueva
    let servidor = servidor
    nueva.transcriptionPublisher.listen {
      servidor.difundir(.evento, json: ["tipo": "voz", "texto": $0.text, "final": $0.isFinal])
    }.store(in: fichasExtra)
    nueva.errorPublisher.listen { [weak self] error in
      Task { @MainActor in self?.anunciar("Transcripción: \(error.localizedDescription)") }
    }.store(in: fichasExtra)
    nueva.start()
  }

  private func cambiarToques(_ activar: Bool) async throws {
    guard activar != (toques != nil) else { return }
    guard activar else {
      toques = nil
      try sesion?.removeInputs()
      return
    }
    guard let nuevos = try await sesionLista().addInputs() else { throw Fallo("Estos lentes no comparten los toques") }
    toques = nuevos
    nuevos.errorPublisher.listen { [weak self] error in
      Task { @MainActor in self?.anunciar("Toques: \(error.localizedDescription)") }
    }.store(in: fichasExtra)
    let servidor = servidor
    lecturas.append(
      Task.detached {
        for await toque in nuevos.events {
          servidor.difundir(.evento, json: ["tipo": "toque", "texto": Self.describir(toque)])
        }
      })
  }

  nonisolated private static func describir(_ toque: InputEvent) -> String {
    switch toque {
    case .nav(let direccion, _, _):
      switch direccion {
      case .up: "Deslizar arriba"
      case .down: "Deslizar abajo"
      case .left: "Deslizar a la izquierda"
      case .right: "Deslizar a la derecha"
      }
    case .select: "Toque"
    case .back: "Atrás"
    case .button: "Botón de acción"
    case .capture(let tipo, _, _):
      switch tipo {
      case .shortPress: "Botón de captura"
      case .hold: "Botón de captura mantenido"
      case .doublePress: "Botón de captura, dos veces"
      }
    case .drag: "Arrastrar"
    @unknown default: "Otro gesto"
    }
  }

  // MARK: - Estado

  private func anunciar(_ texto: String) {
    servidor.difundir(.evento, json: ["tipo": "aviso", "texto": texto])
  }

  func estado() -> [String: Any] {
    var json: [String: Any] = [
      "registrado": registro == .registered,
      "sesion": "\(sesionEstado)",
      "video": "\(videoEstado)",
      "calidad": calidad,
      "fps": Int(fps),
      "ahorro": ahorro,
      "movimiento": movimiento != nil,
      "transcripcion": transcripcion != nil,
      "toques": toques != nil,
    ]
    json["microfono"] = sonido.microfono
    json["altavoz"] = sonido.salida
    let todos = Wearables.shared.devices.compactMap { Wearables.shared.deviceForIdentifier($0) }
    if let lentes = todos.first(where: { $0.linkState == .connected }) ?? todos.first {
      var datos: [String: Any] = [
        "nombre": lentes.nameOrId(),
        "conexion": Self.nombre(lentes.linkState),
        "cargando": lentes.chargingState == .charging,
        "compatibilidad": "\(lentes.compatibility())",
        "temperatura": Self.nombre(lentes.thermalLevel),
      ]
      datos["bateria"] = lentes.batteryLevel
      if lentes.donState != .unknown { datos["puestos"] = lentes.donState == .donned }
      if lentes.hingeState != .unknown { datos["abiertos"] = lentes.hingeState == .open }
      json["lentes"] = datos
    }
    return json
  }

  private static func nombre(_ estado: LinkState) -> String {
    switch estado {
    case .connected: "connected"
    case .connecting: "connecting"
    default: "disconnected"
    }
  }

  private static func nombre(_ nivel: ThermalLevel) -> String {
    switch nivel {
    case .none, .light: "normal"
    case .moderate: "templados"
    case .severe, .critical, .emergency, .shutdown: "calientes"
    default: ""
    }
  }

  private func difundirEstado(siempre: Bool = false) {
    direccion = Servidor.direccion()
    espectadores = servidor.espectadores
    guard let datos = try? JSONSerialization.data(withJSONObject: estado(), options: .sortedKeys) else { return }
    guard siempre || datos != ultimoEstado else { return }
    ultimoEstado = datos
    servidor.difundir(.estado, datos)
  }

  private func esperar(_ segundos: Double, _ condicion: () -> Bool) async -> Bool {
    let limite = Date().addingTimeInterval(segundos)
    while !condicion() {
      if Date() > limite { return false }
      try? await Task.sleep(nanoseconds: 100_000_000)
    }
    return true
  }
}
