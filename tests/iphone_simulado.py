"""iPhone con iOS 27 simulado a nivel de protocolo: servicio USB de Apple, túnel, vídeo, sonido y toques.

Sirve para comprobar que la app pide lo mismo que pymobiledevice3, que es lo que funciona en un
iPhone real. Necesita Linux, ser root (crea una interfaz TUN) y un Python con pymobiledevice3.

    python iphone_simulado.py --video pantalla.h265 [--audio tono.eld] [--anotar pedido.jsonl]
"""

import argparse
import asyncio
import datetime
import fcntl
import hashlib
import json
import os
import plistlib
import random
import signal
import socket
import ssl
import struct
import subprocess
import tempfile
import time
import uuid
from contextlib import suppress

from cryptography import x509
from cryptography.hazmat.primitives import hashes, serialization
from cryptography.hazmat.primitives.asymmetric import rsa
from cryptography.x509.oid import NameOID
from hyperframe.frame import DataFrame, Frame, HeadersFrame, SettingsFrame, WindowUpdateFrame
from pymobiledevice3.remote.xpc_message import (
    XpcFlags,
    XpcInt64Type,
    XpcMessageType,
    XpcUInt64Type,
    XpcWrapper,
    XpcWrapperHeader,
    create_xpc_wrapper,
    decode_xpc_object,
)

UDID = "00008110-000000000000001E"
UDID_OTRO = "00008103-000000000000002F"
RED = "fd5e:9e1:1::"
RED4 = "10.77.{}."  # dentro de Linux el túnel va por IPv4: así no hace falta que el núcleo tenga IPv6
IP = RED + "1"
FINAL_NAL = bytes.fromhex("04f00ac0000003000004ec0ab003")  # lo que añade el iPhone tras cada imagen
ANCHO, ALTO = 1206, 2622
SIN_RR = 6.0  # el iPhone corta a los 20 s si no recibe informes; aquí antes, para no esperar


class Simulado:
    def __init__(self, op):
        self.op = op
        self.t0 = time.monotonic()
        self.anotado = open(op.anotar, "w") if op.anotar else None
        self.contexto_tls = certificado()
        self.puertos = {62078: self.lockdown}
        self.tuneles = {}
        self.confiados = set()
        self.record_viejo = plistlib.dumps({"HostID": "VIEJO", "SystemBUID": "VIEJO"})
        self.usa_viejo = False
        self.modo_desarrollador = not op.sin_modo_desarrollador
        self.intentos_pair = 0
        self.medios = {}
        self.giro = 0
        self.avisos_giro = []
        self.instalado = False
        self.recibidos = {}
        texto = {"public.utf8-plain-text": {"data": "copiado en el iPhone ñ".encode()}}
        self.copiado = [{"types": list(texto), "data": texto}]
        clave = rsa.generate_private_key(65537, 2048).public_key()
        self.wifi_permitido = False
        self.es_otro = False
        self.latidos = 0
        self.por_wifi = set()
        self.por_usb = set()
        self.valores = {
            "UniqueDeviceID": UDID,
            "ProductVersion": op.version,
            "BuildVersion": "24C100",
            "ProductType": "iPhone15,2",
            "DeviceClass": "iPhone",
            "DeviceName": "iPhone de prueba",
            "WiFiAddress": "aa:bb:cc:dd:ee:ff",
            "UniqueChipID": 30,
            "DevicePublicKey": clave.public_bytes(serialization.Encoding.PEM, serialization.PublicFormat.PKCS1),
        }

    def anotar(self, que, datos=None):
        linea = {"t": round(time.monotonic() - self.t0, 3), "que": que, "datos": datos}
        if self.anotado:
            self.anotado.write(json.dumps(linea, default=en_texto) + "\n")
            self.anotado.flush()

    # ---- servicio USB de Apple (usbmuxd) ----
    async def usbmuxd(self, lector, escritor):
        with suppress(asyncio.IncompleteReadError, ConnectionError, ssl.SSLError):
            while True:
                largo, _, _, tag = struct.unpack("<4I", await lector.readexactly(16))
                m = plistlib.loads(await lector.readexactly(largo - 16))
                puerto = struct.unpack(">H", struct.pack("<H", m["PortNumber"]))[0] if "PortNumber" in m else 0
                r = self.responder_usb(m, puerto)
                cuerpo = plistlib.dumps(r)
                escritor.write(struct.pack("<4I", len(cuerpo) + 16, 1, 8, tag) + cuerpo)
                await escritor.drain()
                if m["MessageType"] == "Connect" and r["Number"] == 0:
                    self.por_usb.add(escritor)
                    self.es_otro = m["DeviceID"] == 2
                    await self.puertos[puerto](lector, escritor)
                    break
        with suppress(Exception):
            escritor.close()

    def responder_usb(self, m, puerto):
        match m["MessageType"]:
            case "ListDevices":
                p = {"ConnectionType": "USB", "ProductID": 4776}
                udids = {1: UDID} if not self.op.sin_dispositivo else {}
                if self.op.otro:
                    udids[2] = UDID_OTRO
                return {
                    "DeviceList": [
                        {"MessageType": "Attached", "DeviceID": n, "Properties": p | {"SerialNumber": u, "DeviceID": n}}
                        for n, u in udids.items()
                    ]
                }
            case "ReadBUID":
                return {"BUID": "BUID-DEL-PC"}
            case "ReadPairRecord":
                self.usa_viejo = True
                return {"PairRecordData": self.record_viejo}
            case "SavePairRecord":
                self.anotar("SavePairRecord")
                return {"MessageType": "Result", "Number": 183}  # lo que hacía el PC de la persona
            case "Connect" if puerto not in self.puertos:
                return {"MessageType": "Result", "Number": 3}
        return {"MessageType": "Result", "Number": 0}

    def mover_cable(self):
        """SIGUSR1: desenchufa el cable, o lo vuelve a enchufar."""
        self.op.sin_dispositivo = not self.op.sin_dispositivo
        self.anotar("cable", "fuera" if self.op.sin_dispositivo else "puesto")
        for e in self.por_usb:
            e.transport.abort()
        self.por_usb.clear()

    # ---- Wi-Fi: el mismo lockdown, en la red y anunciado por Bonjour ----
    async def ofrecer_wifi(self):
        async def atender(lector, escritor):
            if not self.wifi_permitido:
                return escritor.transport.abort()
            with suppress(asyncio.IncompleteReadError, ConnectionError, ssl.SSLError):
                await self.lockdown(lector, escritor, wifi=True)
            escritor.close()

        await asyncio.start_server(atender, self.op.wifi, 62078)
        if self.op.sin_bonjour:
            return
        s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        s.bind(("0.0.0.0", 5353))
        grupo = socket.inet_aton("224.0.0.251") + socket.inet_aton(self.op.wifi)
        s.setsockopt(socket.IPPROTO_IP, socket.IP_ADD_MEMBERSHIP, grupo)
        s.setblocking(False)
        servicio = b"\x0d_apple-mobdev2\x04_tcp\x05local\0".replace(b"\x0d", bytes([len("_apple-mobdev2")]))

        def pregunta():
            d, de = s.recvfrom(9000)
            if d[2] & 0x80 or servicio not in d or not self.wifi_permitido:
                return
            self.anotar("bonjour", de)
            instancia = b"22:33:44:55:66:77@fe80::1-supportsRP-24"  # la dirección privada, no la de la ficha
            r = d[:2] + struct.pack(">5H", 0x8400, 1, 1, 0, 1) + servicio + b"\0\x0c\0\1"
            ptr = bytes([len(instancia)]) + instancia + b"\xc0\x0c"
            r += b"\xc0\x0c" + struct.pack(">HHIH", 12, 1, 10, len(ptr)) + ptr
            r += b"\x06iPhone\x05local\0" + struct.pack(">HHIH", 1, 0x8001, 10, 4) + socket.inet_aton(self.op.wifi)
            s.sendto(r, de)

        asyncio.get_running_loop().add_reader(s, pregunta)

    async def servicio_wifi(self, nombre, destino):
        async def atender(lector, escritor):
            self.por_wifi.add(escritor)
            if nombre != "com.apple.mobile.heartbeat":
                asyncio.get_running_loop().call_later(4, self.exigir_latido, nombre, escritor)
            with suppress(asyncio.IncompleteReadError, ConnectionError, ssl.SSLError, OSError):
                await self.con_tls(destino)(lector, escritor)
            self.por_wifi.discard(escritor)
            escritor.close()

        s = await asyncio.start_server(atender, self.op.wifi, 0)
        return s.sockets[0].getsockname()[1]

    def exigir_latido(self, nombre, escritor):
        if not self.latidos and escritor in self.por_wifi:
            self.anotar("cortado sin latido", nombre)
            escritor.transport.abort()

    async def latido(self, lector, escritor):
        self.latidos += 1
        self.anotar("latido abierto")
        try:
            while True:
                escribir_plist(escritor, {"Command": "Marco", "Interval": 10})
                assert (await asyncio.wait_for(leer_plist(lector), 3))["Command"] == "Polo"
                with suppress(TimeoutError):  # si el PC cierra, se nota al momento
                    await asyncio.wait_for(lector.readexactly(1), 1)
        finally:
            self.latidos -= 1
            self.anotar("latido cerrado")
            for e in list(self.por_wifi):
                if e is not escritor:
                    e.transport.abort()

    # ---- lockdown ----
    async def lockdown(self, lector, escritor, wifi=False):
        cifrar = False
        valores = self.valores
        if self.es_otro and not wifi:
            valores = valores | {"UniqueDeviceID": UDID_OTRO, "DeviceName": self.op.otro, "ProductType": "iPad13,1"}
            self.anotar("lockdown del otro")
        while True:
            m = await leer_plist(lector)
            r = {"Request": m["Request"]}
            match m["Request"]:
                case "QueryType":
                    r["Type"] = "com.apple.mobile.lockdown"
                case "GetValue" if m.get("Key") == "DeveloperModeStatus":
                    r["Value"] = self.modo_desarrollador
                case "GetValue" if m.get("Domain") == "com.apple.mobile.wireless_lockdown":
                    r["Value"] = self.wifi_permitido
                case "SetValue":
                    self.anotar("SetValue", [m["Domain"], m["Key"], m["Value"]])
                    self.wifi_permitido = m["Value"]
                case "GetValue":
                    clave = m.get("Key")
                    if clave and clave not in valores:
                        r["Error"] = "MissingValue"
                    else:
                        r["Value"] = valores[clave] if clave else valores
                case "Pair" if wifi:
                    r["Error"] = "ProhibitedOverNetwork"
                case "Pair":
                    self.intentos_pair += 1
                    self.usa_viejo = False
                    if self.intentos_pair <= self.op.dudas_al_confiar:
                        r["Error"] = "PairingDialogResponsePending"
                    else:
                        self.anotar("Confiar")
                        self.confiados.add(m["PairRecord"]["HostID"])
                        r["EscrowBag"] = b"x" * 32
                case "StartSession" if m["HostID"] in self.confiados and not self.usa_viejo:
                    r |= {"SessionID": "1", "EnableSessionSSL": True}
                    cifrar = True
                case "StartSession":
                    self.usa_viejo = False
                    r["Error"] = "InvalidHostID"
                case "StartService":
                    destino = {
                        "com.apple.internal.devicecompute.CoreDeviceProxy": self.tunel,
                        "com.apple.amfi.lockdown": self.amfi,
                        "com.apple.mobile.assertion_agent": self.despierto,
                        "com.apple.mobile.heartbeat": self.latido,
                        "com.apple.afc": self.archivos_afc if self.op.fotos else None,
                    }.get(m["Service"])
                    if destino is None:
                        r["Error"] = "InvalidService"
                    elif wifi:
                        self.anotar("servicio por Wi-Fi", m["Service"])
                        puerto = await self.servicio_wifi(m["Service"], destino)
                        r |= {"Port": puerto, "Service": m["Service"], "EnableServiceSSL": True}
                    else:
                        puerto = 50000 + len(self.puertos)
                        self.puertos[puerto] = self.con_tls(destino)
                        r |= {"Port": puerto, "Service": m["Service"], "EnableServiceSSL": True}
            escribir_plist(escritor, r)
            await escritor.drain()
            if cifrar:
                await escritor.start_tls(self.contexto_tls)
                cifrar = False

    def con_tls(self, destino):
        async def servir(lector, escritor):
            await escritor.start_tls(self.contexto_tls)
            await destino(lector, escritor)

        return servir

    async def amfi(self, lector, escritor):
        while True:
            self.anotar("amfi", await leer_plist(lector))
            escribir_plist(escritor, {"success": True})

    async def despierto(self, lector, escritor):
        while True:
            self.anotar("mantener despierto", await leer_plist(lector))
            escribir_plist(escritor, {"Status": "OK"})

    async def archivos_afc(self, lector, escritor):
        """Los archivos de `--fotos`, como los da el servicio que usa iTunes."""
        raiz, abiertos = os.path.realpath(self.op.fotos), {}
        while True:
            _, total, parte, numero, orden = struct.unpack("<8s4Q", await lector.readexactly(40))
            carga = await lector.readexactly(total - 40)
            tipo, r, datos = 1, struct.pack("<Q", 0), b""
            try:
                if orden in (3, 0xA):
                    ruta = raiz + carga.rstrip(b"\0").decode()
                    if orden == 3:
                        tipo, r, datos = 2, b"", "\0".join([".", "..", *os.listdir(ruta), ""]).encode()
                    else:
                        i = os.stat(ruta)
                        campos = {"st_size": i.st_size, "st_blocks": 8, "st_nlink": 1, "st_ifmt": "S_IFREG",
                                  "st_mtime": i.st_mtime_ns, "st_birthtime": i.st_mtime_ns}  # fmt: skip
                        tipo, r, datos = 2, b"", "".join(f"{k}\0{v}\0" for k, v in campos.items()).encode()
                elif orden == 0xD:
                    assert carga[0] == 1, "solo se debe leer"
                    self.anotar("abre", carga[8:].rstrip(b"\0").decode())
                    abiertos[len(abiertos) + 1] = open(raiz + carga[8:].rstrip(b"\0").decode(), "rb")
                    tipo, r = 0xE, struct.pack("<Q", len(abiertos))
                elif orden == 0xF:
                    cual, cuanto = struct.unpack("<QQ", carga[:16])
                    tipo, r, datos = 2, b"", abiertos[cual].read(cuanto)
                elif orden == 0x12:
                    tipo, r = 0x13, struct.pack("<Q", abiertos[struct.unpack("<Q", carga)[0]].tell())
                elif orden != 0x14:
                    self.anotar("orden de archivos inesperada", orden)
            except OSError:
                r = struct.pack("<Q", 8)
            largo = 40 + len(r)
            escritor.write(struct.pack("<8s4Q", b"CFA6LPAA", largo + len(datos), largo, numero, tipo) + r + datos)
            await escritor.drain()

    # ---- túnel: los paquetes IPv6 van y vienen de una interfaz TUN de Linux ----
    async def tunel(self, lector, escritor):
        assert await lector.readexactly(8) == b"CDTunnel"
        (largo,) = struct.unpack(">H", await lector.readexactly(2))
        pedido = json.loads(await lector.readexactly(largo))
        cliente = f"{RED}{len(self.tuneles) + 2:x}"
        self.tuneles[cliente] = escritor
        self.anotar("túnel", pedido)
        respuesta = json.dumps(
            {
                "type": "serverHandshakeResponse",
                "clientParameters": {"address": cliente, "mtu": self.op.mtu, "netmask": "ffff:ffff:ffff:ffff::"},
                "serverAddress": IP,
                "serverRSDPort": 58783,
            }
        ).encode()
        escritor.write(b"CDTunnel" + struct.pack(">H", len(respuesta)) + respuesta)
        try:
            while True:
                cabecera = await lector.readexactly(40)
                cuerpo = await lector.readexactly(struct.unpack(">H", cabecera[4:6])[0])
                os.write(self.tun, a_ipv4(cabecera, cuerpo))
        finally:
            self.anotar("túnel cerrado")

    def del_tun(self):
        with suppress(BlockingIOError):
            while True:
                paquete = os.read(self.tun, 65535)
                if paquete[0] >> 4 == 4:
                    escritor = self.tuneles.get(f"{RED}{paquete[19]:x}")
                    if escritor and not escritor.is_closing():
                        escritor.write(a_ipv6(paquete))

    def abrir_tun(self):
        self.tun = os.open("/dev/net/tun", os.O_RDWR | os.O_NONBLOCK)
        nombre = fcntl.ioctl(self.tun, 0x400454CA, struct.pack("16sH22x", b"iphone%d", 0x1001))[:16]
        nombre = nombre.rstrip(b"\0").decode()
        subprocess.run(["ip", "link", "set", nombre, "mtu", str(self.op.mtu - 20), "up"], check=True)
        subprocess.run(["ip", "addr", "add", f"{IP4}/24", "dev", nombre], check=True)
        asyncio.get_running_loop().add_reader(self.tun, self.del_tun)

    # ---- servicios dentro del túnel (RemoteXPC) ----
    async def servir(self):
        servidor = await asyncio.start_server(self.usbmuxd, "127.0.0.1", self.op.puerto)
        if self.op.version.startswith("27"):
            self.abrir_tun()
            self.servicios = {}
            await self.ofrecer("com.apple.security.cryptexd.remote", self.cryptexd)
            if not self.op.sin_imagen:
                await self.ofrecer_pantalla()
            await asyncio.start_server(self.xpc("rsd", self.rsd), IP4, 58783)
            if self.op.firmar:
                await asyncio.start_server(self.firmar, "127.0.0.1", 80)
        if self.op.wifi:
            await self.ofrecer_wifi()
        asyncio.get_running_loop().add_signal_handler(signal.SIGUSR1, self.mover_cable)
        print("listo", flush=True)
        await servidor.serve_forever()

    async def ofrecer(self, nombre, atender):
        s = await asyncio.start_server(self.xpc(nombre, atender), IP4, 0)
        self.servicios[nombre] = s.sockets[0].getsockname()[1]

    async def ofrecer_pantalla(self):
        await self.ofrecer("com.apple.coredevice.deviceinfo", self.deviceinfo)
        await self.ofrecer("com.apple.coredevice.displayservice", self.displayservice)
        await self.ofrecer("com.apple.coredevice.hid.universalhidservice", self.universalhid)
        await self.ofrecer("com.apple.coredevice.hid.indigo", self.indigo)
        await self.ofrecer("com.apple.coredevice.devicecontrol", self.devicecontrol)
        await self.ofrecer("com.apple.coredevice.pasteboardservice", self.portapapeles)

    def xpc(self, nombre, atender):
        async def conexion(lector, escritor):
            with suppress(asyncio.IncompleteReadError, ConnectionError):
                await self.conversar(nombre, atender, lector, escritor)
            escritor.close()

        return conexion

    async def conversar(self, nombre, atender, lector, escritor):
        assert (await lector.readexactly(24)).startswith(b"PRI * HTTP/2.0")
        for f in (
            SettingsFrame(settings={SettingsFrame.MAX_CONCURRENT_STREAMS: 100, SettingsFrame.INITIAL_WINDOW_SIZE: 1048576}),
            WindowUpdateFrame(stream_id=0, window_increment=983041),
        ):
            escritor.write(f.serialize())

        def enviar(datos, canal=3, numero=0):
            crudo = create_xpc_wrapper(datos, message_id=numero)
            for i in range(0, len(crudo), 16000):
                escritor.write(DataFrame(stream_id=canal, data=crudo[i : i + 16000]).serialize())

        pendiente, archivos = {1: b"", 3: b""}, {}
        while True:
            f, largo = Frame.parse_frame_header(memoryview(await lector.readexactly(9)))
            f.parse_body(memoryview(await lector.readexactly(largo)))
            if isinstance(f, SettingsFrame) and "ACK" not in f.flags:
                escritor.write(SettingsFrame(flags=["ACK"]).serialize())
            elif isinstance(f, HeadersFrame):
                escritor.write(HeadersFrame(stream_id=f.stream_id, flags=["END_HEADERS"]).serialize())
            elif isinstance(f, DataFrame) and f.stream_id > 3:
                archivos[f.stream_id] = archivos.get(f.stream_id, b"") + f.data
                if f.data:
                    for canal in (0, f.stream_id):
                        escritor.write(WindowUpdateFrame(stream_id=canal, window_increment=len(f.data)).serialize())
                if "END_STREAM" in f.flags:
                    preambulo = XpcWrapperHeader.parse(archivos[f.stream_id][: XpcWrapperHeader.SIZE])
                    contenido = archivos.pop(f.stream_id)[XpcWrapperHeader.SIZE + preambulo.size :]
                    huella = hashlib.sha256(contenido).hexdigest()
                    self.recibidos[preambulo.message_id] = [len(contenido), huella]
                    if len(self.recibidos) == 5:
                        self.anotar("archivos", dict(sorted(self.recibidos.items())))
                        await self.ofrecer_pantalla()
                        self.instalado = True
                        enviar({"error": XpcInt64Type(0), "argv": {}}, 3)
            elif isinstance(f, DataFrame):
                pendiente[f.stream_id] += f.data
                if f.data:
                    for canal in (0, f.stream_id):
                        escritor.write(WindowUpdateFrame(stream_id=canal, window_increment=len(f.data)).serialize())
                while len(b := pendiente[f.stream_id]) >= XpcWrapperHeader.SIZE:
                    total = XpcWrapperHeader.SIZE + XpcWrapperHeader.parse(b[: XpcWrapperHeader.SIZE]).size
                    if len(b) < total:
                        break
                    pendiente[f.stream_id] = b[total:]
                    m = XpcWrapper.parse(b[:total])
                    if m.payload is None or not m.payload.data:
                        vacio = XpcWrapper(flags=XpcFlags.ALWAYS_SET).build()
                        escritor.write(DataFrame(stream_id=f.stream_id, data=vacio).serialize())
                        continue
                    datos = decode_xpc_object(m.payload)
                    if m.flags & XpcFlags.FILE_TX_STREAM_RESPONSE:
                        continue
                    if nombre != "rsd":
                        self.anotar(nombre, con_tipos(m.payload))
                    r = atender(datos, lambda d, canal=1: enviar(d, canal), escritor)
                    if r is not None:
                        enviar(r, 1 if nombre == "rsd" else 3, m.message_id)
            await escritor.drain()

    def rsd(self, _datos, _empujar, _escritor):
        servicios = {
            n: {
                "Entitlement": "com.apple.private.CoreDevice.canInstallCustomerContent",
                "Port": str(p),
                "Properties": {"UsesRemoteXPC": True, "ServiceVersion": XpcInt64Type(1), "Features": FUNCIONES},
            }
            for n, p in self.servicios.items()
        }
        propiedades = {k: self.valores[k] for k in ("BuildVersion", "ProductType", "UniqueDeviceID", "UniqueChipID")}
        propiedades["UniqueChipID"] = XpcUInt64Type(30)
        return {
            "MessageType": "Handshake",
            "MessagingProtocolVersion": XpcUInt64Type(5),
            "Properties": propiedades | {"OSVersion": self.op.version},
            "Services": servicios,
            "UUID": uuid.uuid4(),
        }

    def pantallas(self):
        modo = {"size": [float(ANCHO), float(ALTO)]}
        return {
            "displays": [
                {"displayId": XpcInt64Type(1), "primary": True, "external": False, "active": True, "name": "LCD",
                 "uniqueId": "PANTALLA-1", "currentMode": modo, "currentOrientation": f"rot{self.giro * 90}"}
            ]
        }  # fmt: skip

    def deviceinfo(self, d, empujar, _):
        if "displayinfoupdates" in d["CoreDevice.featureIdentifier"]:
            self.avisos_giro.append(empujar)
            empujar({"CoreDevice.XPCMessageKey.sideChannelStatus": {"pushing": {"elements": [self.pantallas()]}}})
            return None
        return {"CoreDevice.output": self.pantallas()}

    def displayservice(self, d, _empujar, escritor):
        entrada = d["CoreDevice.input"]
        quien = escritor.get_extra_info("peername")[0]  # cada túnel lleva lo suyo, como si fueran dos aparatos
        if "stopmediastream" in d["CoreDevice.featureIdentifier"]:
            for (de, _), medio in self.medios.items():
                if de == quien:
                    medio.cancel()
            return {"CoreDevice.output": {"stopped": True}}
        if self.op.camara_ocupada:
            info = {"NSLocalizedDescription": "Camera or microphone in use"}
            return {"CoreDevice.error": {"code": XpcInt64Type(9022), "domain": "com.apple.dt", "userInfo": info}}
        tipo = entrada["type"]
        oferta = plistlib.loads(entrada["negotiatorOffer"])
        self.anotar(f"oferta {tipo}", oferta)
        medio = Medio(self, tipo, entrada["receiverIP"], entrada["receiverPort"])
        if anterior := self.medios.get((quien, tipo)):
            anterior.cancel()
        self.medios[quien, tipo] = asyncio.create_task(medio.emitir())
        config = {
            "SourcePort": XpcInt64Type(medio.puerto),
            "LocalSSRC": XpcInt64Type(medio.ssrc),
            "RemoteSSRC": XpcInt64Type(medio.ssrc_pc),
            "RxPayloadType": XpcInt64Type(100 if tipo == "video" else 101),
        }
        return {
            "CoreDevice.output": {
                "connection": {"options": entrada["options"], "streamConfig": config},
                "negotiatorAnswer": b"",
            }
        }

    def universalhid(self, d, _empujar, _):
        p = d["payload"]
        if "createService" in p:
            return {"serviceID": XpcUInt64Type(p["createService"]["_0"]["_ServiceID"])}
        if "send" in p:
            return None
        return {"connectedServices": [{"_ServiceID": XpcUInt64Type(257), "displayUUID": "PANTALLA-1"}]}

    def indigo(self, _d, _empujar, _):
        return None

    def devicecontrol(self, d, _empujar, _):
        self.giro = (self.giro + (1 if d["payload"]["rotate"]["_0"] == "right" else 3)) % 4
        for empujar in self.avisos_giro:
            empujar({"CoreDevice.XPCMessageKey.sideChannelStatus": {"pushing": {"elements": [self.pantallas()]}}})
        postura = ["portrait", "landscapeLeft", "portraitUpsideDown", "landscapeRight"][self.giro]
        return {"currentDeviceOrientation": postura, "currentDeviceNonFlatOrientation": postura,
                "currentDeviceOrientationLocked": False}  # fmt: skip

    def portapapeles(self, d, _empujar, _):
        if d["command"] == "SET":
            self.copiado = d["items"]
            self.anotar("pegar", [[t, len(v["data"]), hashlib.sha256(v["data"]).hexdigest()] for i in d["items"] for t, v in i["data"].items()])
            return {"command": "SET_REPLY", "pasteboard": {"items": self.copiado}}
        if d["command"] == "RESOLVE":
            return {"command": "DATA", "data": self.copiado[d["itemIndex"]]["data"][d["type"]]["data"]}
        cosas = self.copiado
        if "allPromised" in d["dataPolicy"]:
            cosas = [{"types": i["types"], "data": {t: {"size": XpcInt64Type(len(v["data"]))} for t, v in i["data"].items()}} for i in cosas]
        return {"command": "PULL_REPLY", "pasteboard": {"items": cosas}}

    def cryptexd(self, d, _empujar, _):
        bien = {"error": XpcInt64Type(0)}
        ddi = [{"remote-cryptex-identifier": "com.apple.MobileAsset.DDI", "remote-cryptex-version": "27.2"}]
        match d["routine"]:
            case "copy-installed":
                return bien | {"argv": {"remote-cryptex-array": ddi if self.instalado or self.op.imagen_a_medias else []}}
            case "read-personalization-id":
                n = {"chip": 0x8130, "bord": 4, "ecid": 30, "cpro": 1, "csec": 1, "clas": 0xF2, "sdom": 1, "cepo": 1}
                return {"argv": {f"img4_chip_{k}": XpcUInt64Type(v) for k, v in n.items()}}
            case "get-nonce":
                return bien | {"argv": {"nonce": b"\1\0" + bytes(range(48)) + b"\0\0" + struct.pack("<I", 48)}}
            case "uninstall":
                self.op.imagen_a_medias = False
                return bien | {"argv": {}}
        return None  # install: responde cuando han llegado los cinco archivos

    async def firmar(self, lector, escritor):
        """Hace del servidor de firmas de Apple. Solo sirve si gs.apple.com apunta aquí."""
        with suppress(asyncio.IncompleteReadError, ConnectionError):
            cabecera = (await lector.readuntil(b"\r\n\r\n")).decode().lower()
            if "100-continue" in cabecera:
                escritor.write(b"HTTP/1.1 100 Continue\r\n\r\n")
            largo = int(cabecera.split("content-length:")[1].split()[0])
            self.anotar("firma", plistlib.loads(await lector.readexactly(largo)))
            r = b"STATUS=0&MESSAGE=SUCCESS&REQUEST_STRING=" + plistlib.dumps({"Cryptex1,Ticket": b"firma falsa"})
            escritor.write(b"HTTP/1.1 200 OK\r\nConnection: close\r\nContent-Length: %d\r\n\r\n" % len(r) + r)
            await escritor.drain()
        escritor.close()


class Medio(asyncio.DatagramProtocol):
    """Emisión RTP de vídeo o sonido. Como el iPhone, se calla si dejan de llegarle informes."""

    def __init__(self, s, tipo, ip, puerto):
        import socket

        self.s, self.tipo, self.destino = s, tipo, (RED4 + str(int(ip.rsplit(":", 1)[1], 16)), puerto)
        self.socket = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
        self.socket.setsockopt(socket.SOL_SOCKET, socket.SO_SNDBUF, 8 << 20)
        self.socket.bind((IP4, 0))
        self.socket.setblocking(False)
        self.puerto = self.socket.getsockname()[1]
        self.ssrc, self.ssrc_pc = 0x11110000 | self.puerto, 0x22220000 | self.puerto
        self.sec, self.enviados, self.ultimo_rr = 65500, 0, time.monotonic()
        self.pedir_clave = False
        self.retenidos = []

    def recibido(self):
        with suppress(BlockingIOError):
            while True:
                b = self.socket.recv(2048)
                i, tipos = 0, []
                while i + 8 <= len(b):
                    largo = (struct.unpack(">H", b[i + 2 : i + 4])[0] + 1) * 4
                    tipos.append(b[i + 1])
                    assert struct.unpack(">I", b[i + 4 : i + 8])[0] == self.ssrc_pc, "SSRC que no es el del PC"
                    if b[i + 1] in (201, 206):
                        assert struct.unpack(">I", b[i + 8 : i + 12])[0] == self.ssrc, "SSRC que no es el del iPhone"
                    i += largo
                if 201 in tipos:
                    self.ultimo_rr = time.monotonic()
                if 206 in tipos:
                    self.pedir_clave = True
                self.s.anotar(f"rtcp {self.tipo}", {"tipos": tipos, "crudo": b.hex()})

    def rtp(self, carga, marca, ts):
        self.sec = (self.sec + 1) & 0xFFFF
        self.enviados += 1
        if self.tipo == "video" and self.s.op.perder and self.enviados % self.s.op.perder == 0:
            return
        pt = (100 if self.tipo == "video" else 101) | (0x80 if marca else 0)
        paquete = struct.pack(">BBHII", 0x80, pt, self.sec, ts, self.ssrc) + carga
        if self.tipo == "video" and self.s.op.golpes:
            self.retenidos.append(paquete)
            return
        with suppress(BlockingIOError, OSError):
            self.socket.sendto(paquete, self.destino)

    async def soltar(self):
        """Hace de Wi-Fi mala: retiene lo enviado y lo suelta todo junto."""
        while True:
            await asyncio.sleep(random.choice([0.005, 0.01, 0.015, 0.02, 0.045, 0.07]))
            ahora, self.retenidos = self.retenidos, []
            for i, paquete in enumerate(ahora):
                with suppress(BlockingIOError, OSError):
                    self.socket.sendto(paquete, self.destino)
                if i % 40 == 39:
                    await asyncio.sleep(0)

    async def emitir(self):
        bucle = asyncio.get_running_loop()
        bucle.add_reader(self.socket, self.recibido)
        latido, soltar = asyncio.create_task(self.latir()), asyncio.create_task(self.soltar())
        try:
            await (self.video() if self.tipo == "video" else self.audio())
        finally:
            latido.cancel()
            soltar.cancel()
            bucle.remove_reader(self.socket)
            self.socket.close()
            self.s.anotar(f"fin {self.tipo}", {"enviados": self.enviados})

    async def latir(self):
        """El iPhone manda un informe cada segundo aunque la pantalla esté quieta."""
        while True:
            with suppress(BlockingIOError, OSError):
                self.socket.sendto(struct.pack(">BBHI5I", 0x80, 200, 6, self.ssrc, 0, 0, 0, 0, 0), self.destino)
            await asyncio.sleep(1)

    def mudo(self):
        return time.monotonic() - self.ultimo_rr > SIN_RR

    async def video(self):
        imagenes = self.s.imagenes
        n, ts, limite, quieta = 0, 1000, time.monotonic(), False
        while not self.mudo():
            if self.pedir_clave:
                self.pedir_clave, n = False, 0
            nals = imagenes[n]
            cargas = [c for nal in nals for c in self.trozos(nal)]
            for i, carga in enumerate(cargas):
                self.rtp(carga, i == len(cargas) - 1, ts)
                if i % 40 == 39:
                    await asyncio.sleep(0)
            # Sin nadie que pida otra, la imagen clave no se repite: se queda en la última.
            n = min(n + 1, len(imagenes) - 1) if n + 1 < len(imagenes) else 1
            ts += 24000 // self.s.op.fps
            limite += 1 / self.s.op.fps
            if self.s.op.quieta and (n > 30 or quieta):
                while not self.pedir_clave and not self.mudo():
                    await asyncio.sleep(0.05)
                self.pedir_clave, n, limite = False, 0, time.monotonic()
                quieta = True  # desde ahora solo repite la imagen completa cuando se la piden
            await asyncio.sleep(max(0, limite - time.monotonic()))

    def trozos(self, nal):
        tipo = (nal[0] >> 1) & 0x3F
        if tipo < 32:
            nal += FINAL_NAL
        if len(nal) <= 1150:
            return [nal]
        cab = bytes([(nal[0] & 0x81) | (49 << 1), nal[1]])
        partes = [nal[i : i + 1100] for i in range(2, len(nal), 1100)]
        ultimo = len(partes) - 1
        return [
            cab + bytes([tipo | (0x80 if i == 0 else 0) | (0x40 if i == ultimo else 0)]) + p for i, p in enumerate(partes)
        ]

    async def audio(self):
        n, limite = 0, time.monotonic()
        while not self.mudo():
            if self.s.sonido:
                self.rtp(self.s.sonido[n % len(self.s.sonido)], True, n * 480)
            n += 1
            limite += 0.01
            await asyncio.sleep(max(0, limite - time.monotonic()))


FUNCIONES = [
    "com.apple.coredevice.feature." + f
    for f in ("getdisplayinfo", "displayinfoupdates", "startmediastream", "stopmediastream", "getmediasupportinfo",
              "remote.universalhidservice", "remote.hid.button")
] + ["CryptexInstall", "ReadIdentifiers"]  # fmt: skip


def con_tipos(o):
    """El contenido de un mensaje XPC con el tipo exacto de cada número, que el iPhone sí distingue."""
    match XpcMessageType(o.type):
        case XpcMessageType.DICTIONARY:
            return {k: con_tipos(v) for k, v in o.data}
        case XpcMessageType.ARRAY:
            return [con_tipos(v) for v in o.data]
        case XpcMessageType.FILE_TRANSFER:
            return f"archivo {o.data.msg_id}: {con_tipos(o.data.data)}"
        case XpcMessageType.STRING:
            return o.data
        case tipo:
            return f"{tipo.name.lower()}:{o.data.hex() if isinstance(o.data, bytes) else o.data}"


def suma(b):
    if len(b) % 2:
        b += b"\0"
    n = sum(struct.unpack(f">{len(b) // 2}H", b))
    while n >> 16:
        n = (n & 0xFFFF) + (n >> 16)
    return ~n & 0xFFFF


def con_suma(protocolo, origen, destino, carga):
    """Recalcula la suma de control de TCP o UDP, que incluye las direcciones."""
    donde = 16 if protocolo == 6 else 6
    b = bytearray(carga)
    b[donde : donde + 2] = b"\0\0"
    n = suma(origen + destino + struct.pack(">HH", protocolo, len(b)) + bytes(b)) or 0xFFFF
    b[donde : donde + 2] = struct.pack(">H", n)
    return bytes(b)


def a_ipv4(cabecera, carga):
    origen, destino = (bytes([10, 77, int(RED4.split(".")[2]), cabecera[i]]) for i in (23, 39))
    b = struct.pack(">BBHHHBBH", 0x45, 0, 20 + len(carga), 0, 0x4000, 64, cabecera[6], 0) + origen + destino
    b = b[:10] + struct.pack(">H", suma(b)) + b[12:]
    return b + con_suma(cabecera[6], origen, destino, carga)


def a_ipv6(paquete):
    prefijo = bytes.fromhex("fd5e09e100010000") + bytes(7)
    origen, destino = prefijo + paquete[15:16], prefijo + paquete[19:20]
    carga, protocolo = paquete[(paquete[0] & 15) * 4 :], paquete[9]
    cabecera = struct.pack(">IHBB", 0x60000000, len(carga), protocolo, 64) + origen + destino
    return cabecera + con_suma(protocolo, origen, destino, carga)


def en_texto(v):
    return v.hex() if isinstance(v, bytes) else str(v)


async def leer_plist(lector):
    (largo,) = struct.unpack(">I", await lector.readexactly(4))
    return plistlib.loads(await lector.readexactly(largo))


def escribir_plist(escritor, datos):
    b = plistlib.dumps(datos)
    escritor.write(struct.pack(">I", len(b)) + b)


def certificado():
    clave = rsa.generate_private_key(65537, 2048)
    nombre = x509.Name([x509.NameAttribute(NameOID.COMMON_NAME, "iPhone")])
    hoy = datetime.datetime.now(datetime.timezone.utc)
    cert = (
        x509.CertificateBuilder().subject_name(nombre).issuer_name(nombre).public_key(clave.public_key())
        .serial_number(1).not_valid_before(hoy - datetime.timedelta(1)).not_valid_after(hoy + datetime.timedelta(9))
        .sign(clave, hashes.SHA256())
    )  # fmt: skip
    contexto = ssl.SSLContext(ssl.PROTOCOL_TLS_SERVER)
    with tempfile.NamedTemporaryFile() as f:
        f.write(cert.public_bytes(serialization.Encoding.PEM))
        pkcs8 = serialization.PrivateFormat.PKCS8
        f.write(clave.private_bytes(serialization.Encoding.PEM, pkcs8, serialization.NoEncryption()))
        f.flush()
        contexto.load_cert_chain(f.name)
    return contexto


def leer_video(ruta):
    """Separa un .h265 (Annex B) en imágenes, cada una con sus NAL."""
    crudo = open(ruta, "rb").read()
    nals = [n.rstrip(b"\0") for n in crudo.replace(b"\0\0\0\1", b"\0\0\1").split(b"\0\0\1") if n]
    imagenes, actual = [], []
    for nal in nals:
        tipo = (nal[0] >> 1) & 0x3F
        if tipo in (35, 39):  # separadores e información adicional: el iPhone no los manda
            continue
        actual.append(nal)
        if tipo < 32:
            imagenes.append(actual)
            actual = []
    return imagenes


def leer_sonido(ruta):
    b, i, salida = open(ruta, "rb").read(), 0, []
    while i < len(b):
        largo = struct.unpack(">H", b[i : i + 2])[0]
        salida.append(b[i + 2 : i + 2 + largo])
        i += 2 + largo
    return salida


if __name__ == "__main__":
    a = argparse.ArgumentParser()
    a.add_argument("--puerto", type=int, default=27015)
    a.add_argument("--version", default="27.2.1")
    a.add_argument("--video")
    a.add_argument("--audio")
    a.add_argument("--golpes", action="store_true", help="el vídeo llega a golpes, como por una Wi-Fi mala")
    a.add_argument("--fps", type=int, default=30)
    a.add_argument("--anotar")
    a.add_argument("--mtu", type=int, default=16000)
    a.add_argument("--perder", type=int, default=0, help="pierde uno de cada N paquetes de vídeo")
    a.add_argument("--dudas-al-confiar", type=int, default=0)
    a.add_argument("--sin-dispositivo", action="store_true")
    a.add_argument("--sin-imagen", action="store_true")
    a.add_argument("--imagen-a-medias", action="store_true", help="el componente figura instalado, pero no funciona")
    a.add_argument("--firmar", action="store_true", help="servidor de firmas falso en 127.0.0.1:80")
    a.add_argument("--sin-modo-desarrollador", action="store_true")
    a.add_argument("--wifi", help="dirección de este equipo en la que además se ofrece por la red")
    a.add_argument("--fotos", metavar="CARPETA", help="lo que hay en el dispositivo: DCIM y PhotoData")
    a.add_argument("--otro", metavar="NOMBRE", help="un segundo dispositivo en el cable, un iPad")
    a.add_argument("--sin-bonjour", action="store_true", help="red que no deja pasar los anuncios")
    a.add_argument("--quieta", action="store_true", help="la pantalla deja de cambiar al segundo")
    a.add_argument("--camara-ocupada", action="store_true")
    op = a.parse_args()
    RED4 = RED4.format(op.puerto % 250)  # así pueden funcionar varios a la vez
    IP4 = RED4 + "1"
    s = Simulado(op)
    s.imagenes = leer_video(op.video) if op.video else []
    s.sonido = leer_sonido(op.audio) if op.audio else []
    with suppress(KeyboardInterrupt):
        asyncio.run(s.servir())
