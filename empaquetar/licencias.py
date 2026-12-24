"""Reúne las licencias de todo lo que va dentro del .exe. uso: licencias.py salida.txt"""

import json
import subprocess
import sys
from pathlib import Path

raiz = Path(__file__).parent.parent
META = ["cargo", "metadata", "--format-version", "1", "--filter-platform", "x86_64-pc-windows-gnu", "--offline"]
datos = json.loads(subprocess.run(META, cwd=raiz, check=True, capture_output=True).stdout)
nodos = {n["id"]: n for n in datos["resolve"]["nodes"]}
pendientes, usados = [datos["resolve"]["root"]], set()
while pendientes:
    i = pendientes.pop()
    if i in usados:
        continue
    usados.add(i)
    # Solo lo que se enlaza en el programa, no lo que se usa para compilarlo.
    pendientes += [d["pkg"] for d in nodos[i]["deps"] if any(k["kind"] is None for k in d["dep_kinds"])]

textos = {}
lista = []
for p in sorted(datos["packages"], key=lambda p: p["name"]):
    if p["id"] not in usados or p["id"] == datos["resolve"]["root"]:
        continue
    lista.append(f"{p['name']} {p['version']}: {p['license'] or 'ver texto'} ({p['repository'] or 'crates.io'})")
    carpeta = Path(p["manifest_path"]).parent
    for f in sorted(carpeta.iterdir()):
        if f.is_file() and f.name.upper().startswith(("LICENSE", "LICENCE", "COPYING", "NOTICE", "COPYRIGHT")):
            textos.setdefault(f.read_text(errors="replace").strip(), []).append(p["name"])

partes = ["iRob Screen incluye estos componentes de otros autores:\n\n" + "\n".join(lista)]
partes += [f"{', '.join(dict.fromkeys(n))}\n\n{t}" for t, n in textos.items()]
Path(sys.argv[1]).write_text(("\n\n" + "=" * 78 + "\n\n").join(partes) + "\n", encoding="utf-8-sig", newline="\r\n")
print(len(lista), "componentes;", len(textos), "textos")
