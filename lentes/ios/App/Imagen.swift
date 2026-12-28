import CoreImage
import CoreMedia
import ImageIO
import VideoToolbox

/// Convierte las imágenes que llegan de los lentes en JPEG para el navegador.
final class Imagen: @unchecked Sendable {
  var alTener: (@Sendable (Data) -> Void)?

  private let cola = DispatchQueue(label: "imagen", qos: .userInteractive)
  private let contexto = CIContext(options: [.cacheIntermediates: false])
  private let candado = NSLock()
  private var enCola = 0
  private var sesion: VTDecompressionSession?

  func recibir(_ muestra: CMSampleBuffer) {
    candado.withLock { enCola += 1 }
    cola.async {
      let atrasada = self.candado.withLock { self.enCola -= 1; return self.enCola > 2 }
      // Hay que descomprimir todas, porque cada una depende de la anterior; lo que se salta es el JPEG.
      guard let pixeles = CMSampleBufferGetImageBuffer(muestra) ?? self.descomprimir(muestra), !atrasada else { return }
      let imagen = CIImage(cvPixelBuffer: pixeles)
      let calidad = CIImageRepresentationOption(rawValue: kCGImageDestinationLossyCompressionQuality as String)
      if let jpeg = self.contexto.jpegRepresentation(
        of: imagen, colorSpace: CGColorSpace(name: CGColorSpace.sRGB)!, options: [calidad: 0.6])
      {
        self.alTener?(jpeg)
      }
    }
  }

  /// Los lentes pueden mandar HEVC aunque se pida la imagen ya descomprimida.
  private func descomprimir(_ muestra: CMSampleBuffer) -> CVPixelBuffer? {
    guard let nuevo = CMSampleBufferGetFormatDescription(muestra), CMSampleBufferGetDataBuffer(muestra) != nil else {
      return nil
    }
    if let sesion, !VTDecompressionSessionCanAcceptFormatDescription(sesion, formatDescription: nuevo) {
      cerrar()
    }
    if sesion == nil {
      let salida = [kCVPixelBufferPixelFormatTypeKey: kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange] as CFDictionary
      VTDecompressionSessionCreate(
        allocator: nil, formatDescription: nuevo, decoderSpecification: nil, imageBufferAttributes: salida,
        outputCallback: nil, decompressionSessionOut: &sesion)
    }
    guard let sesion else { return nil }
    // Sin opciones asíncronas, el bloque se ejecuta antes de que la llamada termine.
    var resultado: CVPixelBuffer?
    let codigo = VTDecompressionSessionDecodeFrame(sesion, sampleBuffer: muestra, flags: [], infoFlagsOut: nil) {
      _, _, pixeles, _, _ in resultado = pixeles
    }
    // iOS invalida la sesión al ir a segundo plano: se crea otra con la imagen siguiente.
    if codigo == kVTInvalidSessionErr { cerrar() }
    return resultado
  }

  private func cerrar() {
    if let sesion { VTDecompressionSessionInvalidate(sesion) }
    sesion = nil
  }
}
