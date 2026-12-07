; Kosh Windows NSIS Installer Script (x64 & ARM64)
!include "MUI2.nsh"

!ifndef TARGET_EXE
  !define TARGET_EXE "..\..\..\target\release\kosh.exe"
!endif
!ifndef OUT_FILE
  !define OUT_FILE "..\..\..\dist\windows\Kosh-Setup.exe"
!endif
!ifndef VERSION
  !define VERSION "0.2.0"
!endif
!ifndef ICO_FILE
  !define ICO_FILE "..\..\assets\kosh.ico"
!endif

Name "Kosh"
OutFile "${OUT_FILE}"
Unicode True
InstallDir "$LOCALAPPDATA\Programs\Kosh"
InstallDirRegKey HKCU "Software\Kosh" "InstallDir"
RequestExecutionLevel user

!define MUI_ICON "${ICO_FILE}"
!define MUI_UNICON "${ICO_FILE}"
!define MUI_ABORTWARNING
!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!define MUI_FINISHPAGE_RUN "$INSTDIR\kosh.exe"
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"

Section "Kosh Core" SecCore
  SetOutPath "$INSTDIR"
  File "${TARGET_EXE}"

  WriteRegStr HKCU "Software\Kosh" "InstallDir" "$INSTDIR"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Kosh" "DisplayName" "Kosh"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Kosh" "Publisher" "Amit Anand"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Kosh" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Kosh" "DisplayVersion" "${VERSION}"
  WriteUninstaller "$INSTDIR\Uninstall.exe"

  CreateDirectory "$SMPROGRAMS\Kosh"
  CreateShortcut "$SMPROGRAMS\Kosh\Kosh.lnk" "$INSTDIR\kosh.exe" "" "$INSTDIR\kosh.exe" 0
  CreateShortcut "$DESKTOP\Kosh.lnk" "$INSTDIR\kosh.exe" "" "$INSTDIR\kosh.exe" 0
SectionEnd

Section "Uninstall"
  Delete "$SMPROGRAMS\Kosh\Kosh.lnk"
  RMDir "$SMPROGRAMS\Kosh"
  Delete "$DESKTOP\Kosh.lnk"
  Delete "$INSTDIR\kosh.exe"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir "$INSTDIR"
  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Kosh"
  DeleteRegKey HKCU "Software\Kosh"
SectionEnd
