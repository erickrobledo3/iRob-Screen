import AVFoundation

/// Altavoz y micrófono de los lentes. Para iOS son unos auriculares Bluetooth normales.
final class Sonido: NSObject, @unchecked Sendable {
  /// Audio del micrófono: PCM de 16 bits, mono, a 16 kHz.
  var alOir: (@Sendable (Data) -> Void)?
  var alPerder: (@Sendable () -> Void)?

  private(set) var microfono: String?
  private let sesion = AVAudioSession.sharedInstance()
  private let motor = AVAudioEngine()
  private let voz = AVSpeechSynthesizer()
  private var reproductor: AVAudioPlayer?

  override init() {
    super.init()
    NotificationCenter.default.addObserver(
      forName: AVAudioSession.routeChangeNotification, object: nil, queue: .main
    ) { [weak self] _ in self?.revisarRuta() }
    NotificationCenter.default.addObserver(
      forName: AVAudioSession.interruptionNotification, object: nil, queue: .main
    ) { [weak self] _ in self?.perder() }
  }

  /// Nombre de la salida Bluetooth, o nil si sonaría en el propio iPhone.
  var salida: String? {
    sesion.currentRoute.outputs.first {
      [.bluetoothA2DP, .bluetoothHFP, .bluetoothLE].contains($0.portType)
    }?.portName
  }

  func hablar(_ texto: String, idioma: String, velocidad: Float) throws {
    try prepararSalida()
    let frase = AVSpeechUtterance(string: texto)
    frase.voice = AVSpeechSynthesisVoice(language: idioma)
    frase.rate = min(max(velocidad, AVSpeechUtteranceMinimumSpeechRate), AVSpeechUtteranceMaximumSpeechRate)
    voz.speak(frase)
  }

  func reproducir(_ datos: Data) throws {
    try prepararSalida()
    guard let nuevo = try? AVAudioPlayer(data: datos), nuevo.play() else {
      throw Fallo("El iPhone no reconoce ese archivo de audio")
    }
    reproductor = nuevo
  }

  func callar() {
    voz.stopSpeaking(at: .immediate)
    reproductor?.stop()
    reproductor = nil
  }

  private func prepararSalida() throws {
    if microfono == nil {
      try sesion.setCategory(.playback)
      try sesion.setActive(true)
    }
    guard salida != nil else {
      throw Fallo("Los lentes no están conectados como audio Bluetooth. Elígelos en el Centro de control del iPhone.")
    }
  }

  func abrirMicrofono() async throws {
    guard microfono == nil else { return }
    guard await AVAudioApplication.requestRecordPermission() else {
      throw Fallo("Permite el micrófono a iRob Glasses en Ajustes del iPhone")
    }
    do {
      try sesion.setCategory(.playAndRecord, mode: .default, options: [.allowBluetoothHFP])
      try sesion.setActive(true)
      // Solo un micrófono Bluetooth: nunca se usa el del iPhone sin avisar.
      guard let entrada = sesion.availableInputs?.first(where: { $0.portType == .bluetoothHFP }) else {
        throw Fallo("No encuentro el micrófono de los lentes por Bluetooth")
      }
      try sesion.setPreferredInput(entrada)
      for _ in 0..<30 where !entraPorBluetooth { try await Task.sleep(nanoseconds: 100_000_000) }
      guard entraPorBluetooth else { throw Fallo("El iPhone no cambió al micrófono de los lentes") }
      try escuchar()
      microfono = entrada.portName
    } catch {
      cerrarMicrofono()
      throw error
    }
  }

  func cerrarMicrofono() {
    motor.inputNode.removeTap(onBus: 0)
    motor.stop()
    microfono = nil
    try? sesion.setCategory(.playback)
    try? sesion.setActive(false, options: .notifyOthersOnDeactivation)
  }

  private var entraPorBluetooth: Bool { sesion.currentRoute.inputs.first?.portType == .bluetoothHFP }

  private func revisarRuta() {
    if microfono != nil && !entraPorBluetooth { perder() }
  }

  private func perder() {
    guard microfono != nil else { return }
    cerrarMicrofono()
    alPerder?()
  }

  private func escuchar() throws {
    let entrada = motor.inputNode
    let origen = entrada.outputFormat(forBus: 0)
    let destino = AVAudioFormat(commonFormat: .pcmFormatInt16, sampleRate: 16_000, channels: 1, interleaved: true)!
    guard origen.sampleRate > 0, let conversor = AVAudioConverter(from: origen, to: destino) else {
      throw Fallo("El micrófono de los lentes no está listo. Prueba otra vez.")
    }
    let alOir = alOir
    entrada.installTap(onBus: 0, bufferSize: 2048, format: origen) { bufer, _ in
      let capacidad = AVAudioFrameCount(Double(bufer.frameLength) * 16_000 / origen.sampleRate) + 32
      guard let convertido = AVAudioPCMBuffer(pcmFormat: destino, frameCapacity: capacidad) else { return }
      var entregado = false
      conversor.convert(to: convertido, error: nil) { _, estado in
        estado.pointee = entregado ? .noDataNow : .haveData
        defer { entregado = true }
        return entregado ? nil : bufer
      }
      if let muestras = convertido.int16ChannelData, convertido.frameLength > 0 {
        alOir?(Data(bytes: muestras[0], count: Int(convertido.frameLength) * 2))
      }
    }
    motor.prepare()
    try motor.start()
  }
}
