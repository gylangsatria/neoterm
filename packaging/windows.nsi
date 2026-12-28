; NeoTerm installer (NSIS 3): per-user install, Start Menu + optional desktop shortcut, uninstaller.
; Built by packaging/windows.sh; stage files must already sit in packaging/build/windows.
; amd64-unicode: the app is 64-bit only, so a 32-bit stub would be pointless.
Target amd64-unicode
!include "MUI2.nsh"
!include "LogicLib.nsh"

!define PKG "${__FILEDIR__}"
!define ROOT "${PKG}/.."
!define STAGE "${PKG}/build/windows"
!define ICON "${PKG}/neoterm.ico"

!ifndef VERSION
  !define VERSION "0.0.0"
!endif
!ifndef VERSIONQUAD
  !define VERSIONQUAD "0.0.0.0"
!endif
!ifndef ESTSIZE
  !define ESTSIZE 20000
!endif
!ifndef OUTFILE
  !define OUTFILE "${ROOT}/dist/neoterm_setup.exe"
!endif

Name "NeoTerm"
Caption "NeoTerm ${VERSION}"
OutFile "${OUTFILE}"

; packaging/windows.sh passes the signer for the generated uninstaller.
!ifdef SIGN_UNINST
  !uninstfinalize '${SIGN_UNINST}'
!endif
InstallDir "$LOCALAPPDATA\Programs\NeoTerm"
InstallDirRegKey HKCU "Software\NeoTerm" "InstallDir"
RequestExecutionLevel user
SetCompressor /SOLID lzma
Icon "${ICON}"
UninstallIcon "${ICON}"

VIProductVersion "${VERSIONQUAD}"
VIFileVersion "${VERSIONQUAD}"
VIAddVersionKey /LANG=1033 "ProductName" "NeoTerm"
VIAddVersionKey /LANG=1033 "FileDescription" "NeoTerm installer"
VIAddVersionKey /LANG=1033 "FileVersion" "${VERSION}"
VIAddVersionKey /LANG=1033 "ProductVersion" "${VERSION}"
VIAddVersionKey /LANG=1033 "CompanyName" "gylangsatria"
VIAddVersionKey /LANG=1033 "LegalCopyright" "MIT"

!define MUI_ABORTWARNING
!define MUI_ICON "${ICON}"
!define MUI_UNICON "${ICON}"
!define MUI_FINISHPAGE_RUN "$INSTDIR\neoterm.exe"
!define MUI_FINISHPAGE_RUN_TEXT "$(RUN_APP)"
!define MUI_FINISHPAGE_LINK "github.com/gylangsatria/neoterm"
!define MUI_FINISHPAGE_LINK_LOCATION "https://github.com/gylangsatria/neoterm"

!insertmacro MUI_PAGE_WELCOME
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH

!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES

!insertmacro MUI_LANGUAGE "English"
!insertmacro MUI_LANGUAGE "Indonesian"

LangString SEC_APP ${LANG_ENGLISH} "NeoTerm (required)"
LangString SEC_APP ${LANG_INDONESIAN} "NeoTerm (wajib)"
LangString SEC_DESKTOP ${LANG_ENGLISH} "Desktop shortcut"
LangString SEC_DESKTOP ${LANG_INDONESIAN} "Shortcut di Desktop"
LangString RUN_APP ${LANG_ENGLISH} "Run NeoTerm"
LangString RUN_APP ${LANG_INDONESIAN} "Jalankan NeoTerm"

Section "$(SEC_APP)" SEC_APP
  SectionIn RO
  SetOutPath "$INSTDIR"
  File "${STAGE}/neoterm.exe"
  File "${ICON}"
  File "/oname=LICENSE.txt" "${ROOT}/LICENSE"
  File "/oname=README.md" "${ROOT}/README.md"
  WriteUninstaller "$INSTDIR\uninstall.exe"

  WriteRegStr HKCU "Software\NeoTerm" "InstallDir" "$INSTDIR"
  WriteRegStr HKCU "Software\NeoTerm" "Version" "${VERSION}"

  !define UNINST "Software\Microsoft\Windows\CurrentVersion\Uninstall\NeoTerm"
  WriteRegStr HKCU "${UNINST}" "DisplayName" "NeoTerm"
  WriteRegStr HKCU "${UNINST}" "DisplayVersion" "${VERSION}"
  WriteRegStr HKCU "${UNINST}" "Publisher" "gylangsatria"
  WriteRegStr HKCU "${UNINST}" "DisplayIcon" "$INSTDIR\neoterm.ico"
  WriteRegStr HKCU "${UNINST}" "InstallLocation" "$INSTDIR"
  WriteRegStr HKCU "${UNINST}" "UninstallString" '"$INSTDIR\uninstall.exe"'
  WriteRegStr HKCU "${UNINST}" "QuietUninstallString" '"$INSTDIR\uninstall.exe" /S'
  WriteRegDWORD HKCU "${UNINST}" "NoModify" 1
  WriteRegDWORD HKCU "${UNINST}" "NoRepair" 1
  WriteRegDWORD HKCU "${UNINST}" "EstimatedSize" ${ESTSIZE}

  CreateDirectory "$SMPROGRAMS\NeoTerm"
  CreateShortcut "$SMPROGRAMS\NeoTerm\NeoTerm.lnk" "$INSTDIR\neoterm.exe" "" "$INSTDIR\neoterm.ico" 0
  CreateShortcut "$SMPROGRAMS\NeoTerm\Uninstall NeoTerm.lnk" "$INSTDIR\uninstall.exe"
SectionEnd

Section "$(SEC_DESKTOP)" SEC_DESKTOP
  CreateShortcut "$DESKTOP\NeoTerm.lnk" "$INSTDIR\neoterm.exe" "" "$INSTDIR\neoterm.ico" 0
SectionEnd

Section "Uninstall"
  Delete "$INSTDIR\neoterm.exe"
  Delete "$INSTDIR\neoterm.ico"
  Delete "$INSTDIR\LICENSE.txt"
  Delete "$INSTDIR\README.md"
  Delete "$INSTDIR\uninstall.exe"
  RMDir "$INSTDIR"
  Delete "$SMPROGRAMS\NeoTerm\NeoTerm.lnk"
  Delete "$SMPROGRAMS\NeoTerm\Uninstall NeoTerm.lnk"
  RMDir "$SMPROGRAMS\NeoTerm"
  Delete "$DESKTOP\NeoTerm.lnk"
  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\NeoTerm"
  DeleteRegKey HKCU "Software\NeoTerm"
SectionEnd
