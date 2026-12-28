import MWDATCore
import MWDATMockDevice
import UIKit
import XCTest

@testable import Lentes

/// Recorre todo el camino con unos lentes simulados por Meta: lentes, app, servidor y un cliente HTTP como el PC.
@MainActor
final class LentesPruebas: XCTestCase {
  private let base = URL(string: "http://127.0.0.1:\(Servidor.puerto)")!

  private func peticion(_ ruta: String, pin: String?, json: [String: Any]? = nil) -> URLRequest {
    var p = URLRequest(url: base.appending(path: ruta))
    p.setValue(pin, forHTTPHeaderField: "X-PIN")
    if let json {
      p.httpMethod = "POST"
      p.httpBody = try? JSONSerialization.data(withJSONObject: json)
    }
    return p
  }

  private func ordenar(_ json: [String: Any], pin: String? = nil) async throws -> [String: Any] {
    let (datos, _) = try await URLSession.shared.data(
      for: peticion("orden", pin: pin ?? Lentes.compartido.pin, json: json))
    return try XCTUnwrap(JSONSerialization.jsonObject(with: datos) as? [String: Any])
  }

  func testDeLosLentesAlPC() async throws {
    let archivos = Bundle(for: Self.self)
    let kit = MockDeviceKit.shared
    kit.enable()
    let falsos = try kit.pairGlasses(model: .rayBanMeta)
    falsos.services.camera.setCameraFeed(fileURL: try XCTUnwrap(archivos.url(forResource: "video", withExtension: "mp4")))
    falsos.services.camera.setCapturedImage(
      fileURL: try XCTUnwrap(archivos.url(forResource: "foto", withExtension: "jpg")))
    falsos.powerOn()
    falsos.unfold()
    falsos.don()
    falsos.setBatteryLevel(63)
    try await Task.sleep(nanoseconds: 3_000_000_000)

    print("RESULTADO estado=\(Lentes.compartido.estado())")

    // La página se sirve sin PIN; lo demás no.
    let (pagina, _) = try await URLSession.shared.data(from: base)
    XCTAssertTrue(String(decoding: pagina, as: UTF8.self).contains("iRob Glasses"))
    let malo = Lentes.compartido.pin == "000000" ? "111111" : "000000"
    let (_, rechazo) = try await URLSession.shared.data(for: peticion("flujo", pin: malo))
    XCTAssertEqual((rechazo as? HTTPURLResponse)?.statusCode, 401)
    let negada = try await ordenar(["accion": "video"], pin: malo)
    XCTAssertEqual(negada["ok"] as? Bool, false)
    XCTAssertEqual(Lentes.compartido.videoEstado, .stopped)

    let (bytes, _) = try await URLSession.shared.bytes(for: peticion("flujo", pin: Lentes.compartido.pin))
    let lectura = Task.detached { () -> (videos: Int, tamano: CGSize?, foto: Bool, bateria: Int?) in
      var hallado: (videos: Int, tamano: CGSize?, foto: Bool, bateria: Int?) = (0, nil, false, nil)
      var lector = bytes.makeAsyncIterator()
      while let tipo = try? await lector.next() {
        var largo = 0
        for _ in 0..<4 { largo = largo << 8 | Int(try await lector.next() ?? 0) }
        var datos = Data(capacity: largo)
        for _ in 0..<largo { if let b = try await lector.next() { datos.append(b) } }
        switch Character(UnicodeScalar(tipo)) {
        case "J":
          hallado.videos += 1
          hallado.tamano = UIImage(data: datos)?.size
          // Con el video ya en marcha se pide la foto, como haría el botón del PC.
          if hallado.videos == 10 { await Lentes.compartido.intentar(["accion": "foto"]) }
        case "P": hallado.foto = UIImage(data: datos) != nil
        case "S":
          let json = try JSONSerialization.jsonObject(with: datos) as? [String: Any]
          if let b = (json?["lentes"] as? [String: Any])?["bateria"] as? Int { hallado.bateria = b }
        default: break
        }
        if hallado.videos >= 10 && hallado.foto && hallado.bateria != nil { break }
      }
      return hallado
    }
    let vigilante = Task {
      try await Task.sleep(nanoseconds: 60_000_000_000)
      lectura.cancel()
    }

    let respuesta = try await ordenar(["accion": "video", "activar": true, "calidad": "media", "fps": 24])
    XCTAssertEqual(respuesta["ok"] as? Bool, true, "\(respuesta)")
    let hallado = try await lectura.value
    vigilante.cancel()
    print("RESULTADO videos=\(hallado.videos) tamano=\(String(describing: hallado.tamano)) foto=\(hallado.foto) bateria=\(String(describing: hallado.bateria)) aviso=\(Lentes.compartido.aviso ?? "-")")
    XCTAssertGreaterThanOrEqual(hallado.videos, 10)
    XCTAssertEqual(hallado.tamano, CGSize(width: 504, height: 896))
    XCTAssertTrue(hallado.foto)
    XCTAssertEqual(hallado.bateria, 63)

    // Cambiar la calidad en marcha, funciones extra y cierre.
    let otra = try await ordenar(["accion": "video", "activar": true, "calidad": "baja", "fps": 15])
    XCTAssertEqual(otra["ok"] as? Bool, true, "\(otra)")
    for funcion in ["movimiento", "transcripcion", "toques"] {
      for activar in [true, false] {
        let r = try await ordenar(["accion": funcion, "activar": activar])
        XCTAssertEqual(r["ok"] as? Bool, true, "\(funcion) \(activar): \(r)")
      }
    }
    // Con el ahorro activado y nadie mirando (el flujo se cortó arriba), la sesión se cierra sola.
    bytes.task.cancel()
    Lentes.compartido.esperaAhorro = 2
    let ahorro = try await ordenar(["accion": "ahorro", "activar": true])
    XCTAssertEqual(ahorro["ok"] as? Bool, true, "\(ahorro)")
    XCTAssertNotEqual(Lentes.compartido.videoEstado, .stopped)
    for _ in 0..<150 where Lentes.compartido.sesionEstado != .stopped { try await Task.sleep(nanoseconds: 100_000_000) }
    XCTAssertEqual(Lentes.compartido.sesionEstado, .stopped)
    XCTAssertEqual(Lentes.compartido.videoEstado, .stopped)
    _ = try await ordenar(["accion": "ahorro", "activar": false])
  }

  func testBloqueaTrasCincoPinMalos() async throws {
    let pin = Lentes.compartido.pin
    _ = try await ordenar(["accion": "callar"])
    let malo = pin == "000000" ? "111111" : "000000"
    for _ in 0..<5 { _ = try await ordenar(["accion": "callar"], pin: malo) }
    let (_, r) = try await URLSession.shared.data(for: peticion("orden", pin: pin, json: ["accion": "callar"]))
    XCTAssertEqual((r as? HTTPURLResponse)?.statusCode, 429)
    try await Task.sleep(nanoseconds: 31_000_000_000)
    let despues = try await ordenar(["accion": "callar"])
    XCTAssertEqual(despues["ok"] as? Bool, true)
  }
}
