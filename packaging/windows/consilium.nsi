; The Windows installer, for the current user, no administrator needed.
;   makensis /DVERSION=0.3.0 /DBIN=target\release\consilium.exe /DOUT=dist packaging\windows\consilium.nsi
Unicode true
ManifestDPIAware true
RequestExecutionLevel user
SetCompressor /SOLID lzma

!include MUI2.nsh
!include x64.nsh

!define ROOT "..\.."
!define UNINST "Software\Microsoft\Windows\CurrentVersion\Uninstall\Consilium"

Name "Consilium"
OutFile "${OUT}\Consilium_${VERSION}_x64-setup.exe"
; The folder and registry key of 0.1 and 0.2, so an update replaces them.
InstallDir "$LOCALAPPDATA\Consilium"
VIProductVersion "${VERSION}.0"
VIAddVersionKey ProductName "Consilium"
VIAddVersionKey ProductVersion "${VERSION}"
VIAddVersionKey FileVersion "${VERSION}"
VIAddVersionKey FileDescription "Consilium installer"
VIAddVersionKey CompanyName "Draconitic Labs"
VIAddVersionKey LegalCopyright "Apache License 2.0"

!define MUI_ICON "${ROOT}\desktop\icons\cluster\consilium.ico"
!define MUI_UNICON "${ROOT}\desktop\icons\cluster\consilium.ico"
!define MUI_FINISHPAGE_RUN "$INSTDIR\Consilium.exe"
!insertmacro MUI_PAGE_LICENSE "${ROOT}\LICENSE"
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

Function .onInit
  ${IfNot} ${RunningX64}
    MessageBox MB_ICONSTOP "Consilium needs 64-bit Windows." /SD IDOK
    Abort
  ${EndIf}
FunctionEnd

Section
  nsExec::Exec 'taskkill /IM Consilium.exe'
  nsExec::Exec 'taskkill /IM grok-chat-desktop.exe'
  Sleep 500
  SetOutPath "$INSTDIR"
  Delete "$INSTDIR\grok-chat-desktop.exe"
  File /oname=Consilium.exe "${BIN}"
  File /oname=LICENSE.txt "${ROOT}\LICENSE"
  File "${ROOT}\THIRD_PARTY_NOTICES.txt"
  WriteUninstaller "$INSTDIR\uninstall.exe"
  CreateShortcut "$SMPROGRAMS\Consilium.lnk" "$INSTDIR\Consilium.exe"
  WriteRegStr HKCU "${UNINST}" DisplayName "Consilium"
  WriteRegStr HKCU "${UNINST}" DisplayVersion "${VERSION}"
  WriteRegStr HKCU "${UNINST}" Publisher "Draconitic Labs"
  WriteRegStr HKCU "${UNINST}" DisplayIcon "$INSTDIR\Consilium.exe"
  WriteRegStr HKCU "${UNINST}" InstallLocation "$INSTDIR"
  WriteRegStr HKCU "${UNINST}" UninstallString '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKCU "${UNINST}" QuietUninstallString '"$INSTDIR\uninstall.exe" /S'
  WriteRegStr HKCU "${UNINST}" URLInfoAbout "https://ai.draconitic.com/consilium"
  WriteRegDWORD HKCU "${UNINST}" NoModify 1
  WriteRegDWORD HKCU "${UNINST}" NoRepair 1
  SectionGetSize 0 $0
  WriteRegDWORD HKCU "${UNINST}" EstimatedSize $0
SectionEnd

; Saved chats and settings stay in %LOCALAPPDATA%\Flintglade\Consilium.
Section Uninstall
  nsExec::Exec 'taskkill /IM Consilium.exe'
  Sleep 500
  Delete "$INSTDIR\Consilium.exe"
  Delete "$INSTDIR\LICENSE.txt"
  Delete "$INSTDIR\THIRD_PARTY_NOTICES.txt"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
  Delete "$SMPROGRAMS\Consilium.lnk"
  Delete "$DESKTOP\Consilium.lnk"
  DeleteRegKey HKCU "${UNINST}"
SectionEnd
