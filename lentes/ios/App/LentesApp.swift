import MWDATCore
import SwiftUI

@main
struct LentesApp: App {
  @StateObject private var lentes: Lentes

  init() {
    // Tiene que ocurrir al arrancar, antes de tocar Wearables.shared.
    do { try Wearables.configure() } catch { NSLog("No se pudo preparar el SDK de Meta: \(error)") }
    _lentes = StateObject(wrappedValue: Lentes.compartido)
  }

  var body: some Scene {
    WindowGroup {
      Pantalla(lentes: lentes)
        .onAppear { UIApplication.shared.isIdleTimerDisabled = true }
        .onOpenURL { url in
          // Vuelta desde Meta AI tras conectar la app o dar un permiso.
          let partes = URLComponents(url: url, resolvingAgainstBaseURL: false)
          guard partes?.queryItems?.contains(where: { $0.name == "metaWearablesAction" }) == true else { return }
          Task {
            do { _ = try await Wearables.shared.handleUrl(url) } catch { lentes.aviso = error.localizedDescription }
          }
        }
    }
  }
}

struct Pantalla: View {
  @ObservedObject var lentes: Lentes
  @Environment(\.scenePhase) private var fase

  private var emitiendo: Bool { lentes.videoEstado != .stopped }

  var body: some View {
    NavigationStack {
      List {
        Section {
          if let imagen = lentes.imagen {
            Image(uiImage: imagen).resizable().scaledToFit().frame(maxWidth: .infinity, maxHeight: 320)
              .accessibilityLabel("Lo que ven los lentes")
          }
          if lentes.registro == .registered {
            Button(emitiendo ? "Detener video" : "Iniciar video", systemImage: emitiendo ? "stop.fill" : "video.fill") {
              lentes.intentar(["accion": "video", "activar": !emitiendo])
            }
          } else {
            Button("Conectar mis lentes", systemImage: "eyeglasses") { lentes.intentar(["accion": "conectar"]) }
          }
        } footer: {
          Text(
            lentes.registro == .registered
              ? "La luz de los lentes se enciende mientras la cámara está activa."
              : "Se abre Meta AI para que lo apruebes. Allí debe estar activado el modo de desarrollador de los lentes.")
        }

        Section {
          LabeledContent("Dirección") {
            Text(lentes.direccion.map { "http://\($0):\(Servidor.puerto)" } ?? "Sin Wi-Fi").textSelection(.enabled)
          }
          LabeledContent("PIN") {
            Text(lentes.pin).font(.title2.monospacedDigit().bold()).textSelection(.enabled)
          }
          LabeledContent("PC conectados", value: "\(lentes.espectadores)")
          Button("Cambiar PIN y desconectar todos", role: .destructive) { lentes.cambiarPin() }
        } header: {
          Text("Panel en el PC")
        } footer: {
          Text(
            lentes.falloServidor
              ?? "Escribe la dirección en el navegador de un PC de la misma red. Deja esta app abierta en pantalla.")
        }

        if lentes.registro == .registered {
          Section {
            Button("Actualizar el componente de los lentes") { lentes.intentar(["accion": "actualizar_app"]) }
            Button("Desvincular de Meta AI", role: .destructive) { lentes.intentar(["accion": "desconectar"]) }
          }
        }
      }
      .navigationTitle("iRob Glasses")
      .onChange(of: fase) { _, nueva in
        if nueva == .active { lentes.encenderServidor() }
      }
      .alert(
        "Algo no salió bien",
        isPresented: Binding(get: { lentes.aviso != nil }, set: { if !$0 { lentes.aviso = nil } })
      ) {
        Button("Aceptar") {}
      } message: {
        Text(lentes.aviso ?? "")
      }
    }
  }
}
