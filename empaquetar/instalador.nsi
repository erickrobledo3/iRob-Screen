Unicode true
Target amd64-unicode
!include MUI2.nsh
!include Win\COM.nsh
!include Win\Propkey.nsh
!define NOMBRE "iRob Screen"
!define CLAVE "Software\Microsoft\Windows\CurrentVersion\Uninstall\iRobScreen"

Name "${NOMBRE}"
OutFile "${SALIDA}"
; Por usuario: no pide permisos de administrador.
RequestExecutionLevel user
InstallDir "$LOCALAPPDATA\Programs\iRob Screen"
SetCompressor /SOLID lzma
ManifestDPIAware true
VIProductVersion "${VERSION}.0"
VIAddVersionKey "ProductName" "${NOMBRE}"
VIAddVersionKey "FileDescription" "Instalador de ${NOMBRE}"
VIAddVersionKey "FileVersion" "${VERSION}"
VIAddVersionKey "LegalCopyright" ""

!define MUI_ICON "icono.ico"
!define MUI_UNICON "icono.ico"
!define MUI_FINISHPAGE_RUN "$INSTDIR\iRob Screen.exe"
!define MUI_FINISHPAGE_RUN_TEXT "Abrir ${NOMBRE}"
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "Spanish"

!macro EsperarCierre un
Function ${un}EsperarCierre
  repetir:
  System::Call 'kernel32::OpenMutexW(i 0x100000, i 0, w "EspejoIphoneAbierto") p .r0'
  ${If} $0 P<> 0
    System::Call 'kernel32::CloseHandle(p r0)'
    MessageBox MB_RETRYCANCEL|MB_ICONEXCLAMATION "Cierra la ventana de ${NOMBRE} para continuar." /SD IDCANCEL IDRETRY repetir
    Abort
  ${EndIf}
FunctionEnd
!macroend
!insertmacro EsperarCierre ""
!insertmacro EsperarCierre "un."

; Pone en un acceso directo la misma identidad que la app da a su ventana (src/barra.rs). Sin ella, al anclarlo a la
; barra de tareas saldría un segundo botón al abrir la app.
!macro Identificar acceso
  !insertmacro ComHlpr_CreateInProcInstance ${CLSID_ShellLink} ${IID_IPersistFile} r0 ""
  ${If} $0 P<> 0
    ${IPersistFile::Load} $0 '("${acceso}",${STGM_READWRITE}).r1'
    ${If} $1 = 0
      ${IUnknown::QueryInterface} $0 '("${IID_IPropertyStore}",.r1)'
      ${If} $1 P<> 0
        System::Call '*${SYSSTRUCT_PROPERTYKEY}(${PKEY_AppUserModel_ID})p.r2'
        System::Call '*(&w32 "iRobScreen")p.r4'
        System::Call '*${SYSSTRUCT_PROPVARIANT}(${VT_LPWSTR},,p r4)p.r3'
        ${IPropertyStore::SetValue} $1 '($2,$3)'
        ${IPropertyStore::Commit} $1 ""
        ${IUnknown::Release} $1 ""
        System::Free $2
        System::Free $3
        System::Free $4
        ${IPersistFile::Save} $0 '("${acceso}",1)'
      ${EndIf}
    ${EndIf}
    ${IUnknown::Release} $0 ""
  ${EndIf}
!macroend

Section
  Call EsperarCierre
  ; Hasta la 1.0.1 se llamaba Espejo iPhone: se retira y se conservan sus datos, con el permiso del iPhone.
  ${IfNot} ${FileExists} "$LOCALAPPDATA\iRobScreen\*.*"
    Rename "$LOCALAPPDATA\EspejoIphone" "$LOCALAPPDATA\iRobScreen"
  ${EndIf}
  !define ANTES "$LOCALAPPDATA\Programs\Espejo iPhone"
  Delete "${ANTES}\Espejo iPhone.exe"
  Delete "${ANTES}\Licencias.txt"
  Delete "${ANTES}\Desinstalar.exe"
  RMDir "${ANTES}"
  Delete "$SMPROGRAMS\Espejo iPhone.lnk"
  Delete "$DESKTOP\Espejo iPhone.lnk"
  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\EspejoIphone"
  SetOutPath "$INSTDIR"
  File "/oname=iRob Screen.exe" "${PROGRAMA}"
  File "/oname=Licencias.txt" "${LICENCIAS}"
  WriteUninstaller "$INSTDIR\Desinstalar.exe"
  CreateShortcut "$SMPROGRAMS\${NOMBRE}.lnk" "$INSTDIR\iRob Screen.exe"
  !insertmacro Identificar "$SMPROGRAMS\${NOMBRE}.lnk"
  CreateShortcut "$DESKTOP\${NOMBRE}.lnk" "$INSTDIR\iRob Screen.exe"
  !insertmacro Identificar "$DESKTOP\${NOMBRE}.lnk"
  WriteRegStr HKCU "${CLAVE}" "DisplayName" "${NOMBRE}"
  WriteRegStr HKCU "${CLAVE}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${CLAVE}" "DisplayIcon" "$INSTDIR\iRob Screen.exe"
  WriteRegStr HKCU "${CLAVE}" "UninstallString" '"$INSTDIR\Desinstalar.exe"'
  WriteRegDWORD HKCU "${CLAVE}" "EstimatedSize" ${TAMANO}
  WriteRegDWORD HKCU "${CLAVE}" "NoModify" 1
  WriteRegDWORD HKCU "${CLAVE}" "NoRepair" 1
  ; Sin este aviso el Explorador puede seguir enseñando el icono de la versión anterior.
  System::Call 'shell32::SHChangeNotify(i 0x08000000, i 0, p 0, p 0)'
SectionEnd

Section Uninstall
  Call un.EsperarCierre
  Delete "$SMPROGRAMS\${NOMBRE}.lnk"
  Delete "$DESKTOP\${NOMBRE}.lnk"
  Delete "$INSTDIR\iRob Screen.exe"
  Delete "$INSTDIR\Licencias.txt"
  Delete "$INSTDIR\Desinstalar.exe"
  RMDir "$INSTDIR"
  ; Datos de la propia app: ventana del navegador, registro y WebDriverAgent.ipa
  RMDir /r "$LOCALAPPDATA\iRobScreen"
  DeleteRegKey HKCU "${CLAVE}"
SectionEnd
