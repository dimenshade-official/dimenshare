; Installer for Dimenshare. Build it with build.ps1, which passes in:
;   VERSION   such as 0.1.0
;   PROGRAM   path of dimenshare.exe
;   DECODER   path of dimenshare-aac.dll, which decodes sound
;   NOTICES   path of the licences of the libraries inside it
;   OUTPUT    path of the installer to write

Unicode true
SetCompressor /SOLID lzma
ManifestDPIAware true
RequestExecutionLevel admin ; for Program Files and the firewall

!include LogicLib.nsh
!include MUI2.nsh
!include x64.nsh

!define NAME "Dimenshare"
; Windows remembers icons by file name and keeps showing the old one after an update, so the
; shortcuts use an icon file whose name is new in every version.
!define ICON "dimenshare-${VERSION}.ico"
!define SOURCE_CODE "https://github.com/dimenshade-official/dimenshare"
!define UNINSTALL_KEY "Software\Microsoft\Windows\CurrentVersion\Uninstall\${NAME}"

Name "${NAME}"
OutFile "${OUTPUT}"
InstallDir "$PROGRAMFILES64\${NAME}"
BrandingText "${NAME} ${VERSION}"

VIProductVersion "${VERSION}.0"
VIAddVersionKey ProductName "${NAME}"
VIAddVersionKey FileDescription "${NAME} Setup"
VIAddVersionKey FileVersion "${VERSION}"
VIAddVersionKey ProductVersion "${VERSION}"
VIAddVersionKey LegalCopyright "GPL-3.0-only"

!define MUI_ICON "..\crates\app\assets\dimenshare.ico"
!define MUI_UNICON "..\crates\app\assets\dimenshare.ico"
!define MUI_WELCOMEFINISHPAGE_BITMAP "${__FILEDIR__}\sidebar.bmp"
!define MUI_WELCOMEFINISHPAGE_BITMAP_STRETCH AspectFitHeight
!define MUI_WELCOMEPAGE_TEXT "$(WELCOME)"
!define MUI_FINISHPAGE_RUN
!define MUI_FINISHPAGE_RUN_FUNCTION StartProgram
!define MUI_FINISHPAGE_TEXT "$(FINISH)"

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "English"
!insertmacro MUI_LANGUAGE "Thai"

LangString WELCOME ${LANG_ENGLISH} "Dimenshare shows the screen of an iPad or iPhone on this PC.$\r$\n$\r$\nSetup copies the program to Program Files, adds shortcuts, and lets devices on the same network reach it through the Windows firewall.$\r$\n$\r$\nClick Install to continue."
LangString WELCOME ${LANG_THAI} "Dimenshare แสดงหน้าจอ iPad หรือ iPhone บนคอมเครื่องนี้$\r$\n$\r$\nตัวติดตั้งจะคัดลอกโปรแกรมไปไว้ใน Program Files สร้างทางลัด และตั้งไฟร์วอลล์ของ Windows ให้อุปกรณ์ในเครือข่ายเดียวกันเชื่อมต่อโปรแกรมนี้ได้$\r$\n$\r$\nกดติดตั้งเพื่อดำเนินการต่อ"
LangString FINISH ${LANG_ENGLISH} "Dimenshare is installed. Start it, then choose it under Screen Mirroring on the iPad."
LangString FINISH ${LANG_THAI} "ติดตั้ง Dimenshare แล้ว เปิดโปรแกรม แล้วเลือกชื่อโปรแกรมใน $\"การสะท้อนหน้าจอ$\" บน iPad"
LangString NEEDS_64_BIT ${LANG_ENGLISH} "Dimenshare needs 64-bit Windows 10 or 11."
LangString NEEDS_64_BIT ${LANG_THAI} "Dimenshare ต้องใช้ Windows 10 หรือ 11 แบบ 64 บิต"
LangString STILL_RUNNING ${LANG_ENGLISH} "Dimenshare is still running. Close it and try again."
LangString STILL_RUNNING ${LANG_THAI} "Dimenshare ยังเปิดอยู่ ปิดโปรแกรมแล้วลองอีกครั้ง"
LangString FIREWALL_FAILED ${LANG_ENGLISH} "The firewall rule could not be added. Windows will ask when Dimenshare starts."
LangString FIREWALL_FAILED ${LANG_THAI} "เพิ่มกฎไฟร์วอลล์ไม่ได้ Windows จะถามเองเมื่อเปิด Dimenshare"
LangString DELETE_SETTINGS ${LANG_ENGLISH} "Also delete your Dimenshare settings and log?"
LangString DELETE_SETTINGS ${LANG_THAI} "ลบการตั้งค่าและบันทึกการทำงานของ Dimenshare ด้วยไหม"

; Thai on a PC with a Thai keyboard, even if Windows itself is in English. The program
; decides in the same way.
!macro ChooseLanguage
  System::Call 'user32::GetKeyboardLayoutList(i 32, @ r1) i.r0'
  ${While} $0 > 0
    System::Call '*$1(i.r2)'
    IntOp $2 $2 & 0x3FF
    ${If} $2 = 0x1E
      StrCpy $LANGUAGE ${LANG_THAI}
    ${EndIf}
    IntOp $1 $1 + 4
    IntOp $0 $0 - 1
  ${EndWhile}
!macroend

; Asks a running Dimenshare to close, and waits until it has.
!macro CloseProgram
  StrCpy $0 0
  ${Do}
    FindWindow $1 "DimenshareWindow"
    ${If} $1 = 0
      ${ExitDo}
    ${EndIf}
    ${If} $0 = 10
      MessageBox MB_ICONSTOP "$(STILL_RUNNING)" /SD IDOK
      Abort
    ${EndIf}
    SendMessage $1 ${WM_CLOSE} 0 0 /TIMEOUT=2000
    Sleep 500
    IntOp $0 $0 + 1
  ${Loop}
  ; The window goes first, and the program a moment later.
  Sleep 1000
!macroend

!macro RemoveFirewallRule
  nsExec::Exec '"$SYSDIR\netsh.exe" advfirewall firewall delete rule name="${NAME}" program="$INSTDIR\dimenshare.exe"'
  Pop $0
!macroend

Function .onInit
  !insertmacro ChooseLanguage
  ${IfNot} ${RunningX64}
    MessageBox MB_ICONSTOP "$(NEEDS_64_BIT)" /SD IDOK
    Abort
  ${EndIf}
  SetRegView 64
  SetShellVarContext all
FunctionEnd

Function un.onInit
  !insertmacro ChooseLanguage
  SetRegView 64
  SetShellVarContext all
FunctionEnd

; Through Explorer, so that the program does not inherit administrator rights.
Function StartProgram
  Exec '"$WINDIR\explorer.exe" "$INSTDIR\dimenshare.exe"'
FunctionEnd

Section
  !insertmacro CloseProgram
  SetOutPath "$INSTDIR"
  File "/oname=dimenshare.exe" "${PROGRAM}"
  File "/oname=dimenshare-aac.dll" "${DECODER}"
  Delete "$INSTDIR\dimenshare-*.ico"
  File "/oname=${ICON}" "${MUI_ICON}"
  File "/oname=LICENSE.txt" "..\LICENSE"
  File "/oname=THIRD-PARTY.txt" "${NOTICES}"
  WriteUninstaller "$INSTDIR\uninstall.exe"
  CreateShortcut "$SMPROGRAMS\${NAME}.lnk" "$INSTDIR\dimenshare.exe" "" "$INSTDIR\${ICON}"
  CreateShortcut "$DESKTOP\${NAME}.lnk" "$INSTDIR\dimenshare.exe" "" "$INSTDIR\${ICON}"

  ; Only for this program, and only from the same network. "Public" networks are included,
  ; because Windows treats many home networks as public.
  !insertmacro RemoveFirewallRule
  nsExec::Exec '"$SYSDIR\netsh.exe" advfirewall firewall add rule name="${NAME}" dir=in action=allow program="$INSTDIR\dimenshare.exe" remoteip=localsubnet profile=any'
  Pop $0
  ${If} $0 != 0
    MessageBox MB_ICONEXCLAMATION "$(FIREWALL_FAILED)" /SD IDOK
  ${EndIf}

  WriteRegStr HKLM "${UNINSTALL_KEY}" DisplayName "${NAME}"
  WriteRegStr HKLM "${UNINSTALL_KEY}" DisplayVersion "${VERSION}"
  WriteRegStr HKLM "${UNINSTALL_KEY}" DisplayIcon "$INSTDIR\${ICON}"
  WriteRegStr HKLM "${UNINSTALL_KEY}" Publisher "${NAME}"
  WriteRegStr HKLM "${UNINSTALL_KEY}" URLInfoAbout "${SOURCE_CODE}"
  WriteRegStr HKLM "${UNINSTALL_KEY}" InstallLocation "$INSTDIR"
  WriteRegStr HKLM "${UNINSTALL_KEY}" UninstallString '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKLM "${UNINSTALL_KEY}" QuietUninstallString '"$INSTDIR\uninstall.exe" /S'
  WriteRegDWORD HKLM "${UNINSTALL_KEY}" NoModify 1
  WriteRegDWORD HKLM "${UNINSTALL_KEY}" NoRepair 1
  SectionGetSize 0 $0
  WriteRegDWORD HKLM "${UNINSTALL_KEY}" EstimatedSize $0
SectionEnd

Section Uninstall
  !insertmacro CloseProgram
  !insertmacro RemoveFirewallRule
  Delete "$DESKTOP\${NAME}.lnk"
  Delete "$SMPROGRAMS\${NAME}.lnk"
  Delete "$INSTDIR\dimenshare.exe"
  Delete "$INSTDIR\dimenshare-aac.dll"
  Delete "$INSTDIR\dimenshare-*.ico"
  Delete "$INSTDIR\LICENSE.txt"
  Delete "$INSTDIR\THIRD-PARTY.txt"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR" ; only if nothing else is in there
  DeleteRegKey HKLM "${UNINSTALL_KEY}"

  SetShellVarContext current
  ${If} ${FileExists} "$APPDATA\${NAME}\data\*.*"
  ${AndIf} ${Cmd} `MessageBox MB_YESNO|MB_ICONQUESTION|MB_DEFBUTTON2 "$(DELETE_SETTINGS)" /SD IDNO IDYES`
    Delete "$APPDATA\${NAME}\data\identity.toml"
    Delete "$APPDATA\${NAME}\data\settings.toml"
    Delete "$APPDATA\${NAME}\data\dimenshare.log"
    Delete "$APPDATA\${NAME}\data\dimenshare.previous.log"
    RMDir "$APPDATA\${NAME}\data"
    RMDir "$APPDATA\${NAME}"
  ${EndIf}
SectionEnd