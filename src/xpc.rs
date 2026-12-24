//! Conversación con los servicios del dispositivo dentro del túnel (RemoteXPC).
//!
//! Los mensajes se escriben aquí en vez de usar los de la biblioteca `idevice` para que lleven
//! exactamente los mismos campos y tipos que ya aceptó un iPhone real.

use idevice::{
    IdeviceError, ReadWrite, RemoteXpcClient, rsd::RsdHandshake, tcp::handle::AdapterHandle, xpc,
    xpc::XPCObject,
};

use crate::error::{Fallo, Resultado, con_limite};

pub const FUNCION: &str = "com.apple.coredevice.feature.";

pub struct Canal(RemoteXpcClient<Box<dyn ReadWrite>>);

impl Canal {
    pub async fn abrir(tunel: &AdapterHandle, indice: &RsdHandshake, servicio: &str) -> Resultado<Self> {
        let puerto = indice.services.get(servicio).map(|s| s.port);
        let puerto = puerto.ok_or_else(|| Fallo::Error(format!("El dispositivo no ofrece {servicio}.")))?;
        con_limite(15, servicio, async {
            let mut c = RemoteXpcClient::new(Box::new(tunel.clone().connect(puerto).await?) as Box<dyn ReadWrite>).await?;
            c.do_handshake().await?;
            Ok::<_, IdeviceError>(Self(c))
        })
        .await
    }

    pub async fn enviar(&mut self, mensaje: XPCObject) -> Result<(), IdeviceError> {
        self.0.send_object(mensaje, false).await
    }

    pub async fn pedir(&mut self, mensaje: XPCObject) -> Result<plist::Dictionary, IdeviceError> {
        self.0.send_object(mensaje, true).await?;
        let r = self.0.recv().await?;
        r.into_dictionary().ok_or_else(|| IdeviceError::UnexpectedResponse("la respuesta no es un diccionario".into()))
    }

    /// Ejecuta una función de CoreDevice y devuelve su resultado.
    pub async fn invocar(&mut self, funcion: &str, accion: Option<&str>, entrada: XPCObject) -> Resultado<plist::Value> {
        let mut r = con_limite(30, funcion, self.pedir(orden(funcion, accion, entrada))).await?;
        if let Some(salida) = r.remove("CoreDevice.output") {
            return Ok(salida);
        }
        let error = r.get("CoreDevice.error").and_then(|e| e.as_dictionary());
        let codigo = error.and_then(|e| e.get("code")).and_then(|c| c.as_signed_integer()).unwrap_or(0);
        let detalle = error
            .and_then(|e| e.get("userInfo")?.as_dictionary()?.get("NSLocalizedDescription")?.as_string())
            .map_or_else(|| format!("{r:?}"), str::to_owned);
        Err(IdeviceError::UnexpectedResponse(format!("{funcion}: {detalle} (código {codigo})")).into())
    }

    /// Abre un aviso continuo: después hay que ir llamando a `siguiente`.
    pub async fn suscribir(&mut self, funcion: &str) -> Result<(), IdeviceError> {
        let entrada = xpc!({
            "actualInput": XPCObject::Dictionary(Default::default()),
            "streamProxy": { "sideChannel": uuid::Uuid::new_v4() }
        });
        self.0.send_object(orden(funcion, None, entrada), true).await
    }

    pub async fn siguiente(&mut self) -> Result<Vec<plist::Value>, IdeviceError> {
        let r = self.0.recv_any().await?;
        let estado = r.as_dictionary().and_then(|d| d.get("CoreDevice.XPCMessageKey.sideChannelStatus"));
        let elementos = estado.and_then(|e| e.as_dictionary()?.get("pushing")?.as_dictionary()?.get("elements")?.as_array());
        elementos.cloned().ok_or_else(|| IdeviceError::UnexpectedResponse(format!("aviso terminado: {r:?}")))
    }
}

fn orden(funcion: &str, accion: Option<&str>, entrada: XPCObject) -> XPCObject {
    let al_azar = || uuid::Uuid::new_v4().to_string();
    let mut m = xpc!({
        "CoreDevice.CoreDeviceDDIProtocolVersion": 2i64,
        "CoreDevice.action": XPCObject::Dictionary(Default::default()),
        "CoreDevice.coreDeviceVersion": {
            "components": [629u64, 3u64],
            "originalComponentsCount": 2i64,
            "stringValue": "629.3"
        },
        "CoreDevice.deviceIdentifier": al_azar(),
        "CoreDevice.featureIdentifier": format!("{FUNCION}{funcion}"),
        "CoreDevice.input": entrada,
        "CoreDevice.invocationIdentifier": al_azar()
    });
    if let (Some(a), XPCObject::Dictionary(d)) = (accion, &mut m) {
        d.insert("CoreDevice.actionIdentifier".into(), format!("com.apple.coredevice.action.{a}").into_xpc());
    }
    m
}

trait EnXpc {
    fn into_xpc(self) -> XPCObject;
}

impl EnXpc for String {
    fn into_xpc(self) -> XPCObject {
        XPCObject::String(self)
    }
}
