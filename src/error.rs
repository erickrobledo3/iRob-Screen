use idevice::IdeviceError;

/// Por qué no se ve todavía la pantalla.
#[derive(Debug)]
pub enum Fallo {
    /// Falta algo que tiene que hacer la persona. El primer texto elige las instrucciones de la página.
    Espera(&'static str, String),
    Error(String),
}

pub type Resultado<T> = Result<T, Fallo>;

impl Fallo {
    pub fn espera<T>(paso: &'static str) -> Resultado<T> {
        Err(Self::Espera(paso, String::new()))
    }
}

impl From<IdeviceError> for Fallo {
    fn from(e: IdeviceError) -> Self {
        let texto = e.to_string();
        match e {
            IdeviceError::PasswordProtected | IdeviceError::DeviceLocked => {
                Self::Espera("confiar", "El dispositivo está bloqueado: pon el código.".into())
            }
            IdeviceError::PairingDialogResponsePending => Self::Espera("confiar", String::new()),
            IdeviceError::UserDeniedPairing => {
                Self::Espera("confiar", "Se tocó «No confiar». Vuelve a conectar el cable para que pregunte otra vez.".into())
            }
            IdeviceError::DeveloperModeNotEnabled => Self::Espera("modo_desarrollador", String::new()),
            // El iPhone solo da la cámara y el micrófono a una app a la vez, y el espejo cuenta como una.
            _ if texto.contains("9022") => Self::Error(
                "El iPhone tiene la cámara o el micrófono en uso. Cierra Cámara, Notas de Voz o la llamada.".into(),
            ),
            _ => Self::Error(texto),
        }
    }
}

impl From<std::io::Error> for Fallo {
    fn from(e: std::io::Error) -> Self {
        Self::Error(e.to_string())
    }
}

impl From<String> for Fallo {
    fn from(e: String) -> Self {
        Self::Error(e)
    }
}

/// Lo mismo, con un límite de tiempo: el iPhone puede dejar una petición sin responder.
pub async fn con_limite<T, E: Into<Fallo>>(
    segundos: u64,
    que: &str,
    tarea: impl Future<Output = Result<T, E>>,
) -> Resultado<T> {
    match tokio::time::timeout(std::time::Duration::from_secs(segundos), tarea).await {
        Ok(r) => r.map_err(Into::into),
        Err(_) => Err(Fallo::Error(format!("{que}: el dispositivo no respondió en {segundos} segundos."))),
    }
}
