Unicode True
!include "MUI2.nsh"
!include "FileFunc.nsh"
Name "Traziel"
OutFile "@OUTFILE@"
InstallDir "$LOCALAPPDATA\Programs\Traziel"
InstallDirRegKey HKCU "Software\Traziel" "InstallDir"
RequestExecutionLevel user
SetCompressor /SOLID lzma
VIProductVersion "@WINDOWS_VERSION@"
VIAddVersionKey "ProductName" "Traziel"
VIAddVersionKey "FileDescription" "Traziel preview installer"
VIAddVersionKey "FileVersion" "@VERSION@"
!define MUI_ICON "@ICON@"
!insertmacro MUI_PAGE_DIRECTORY
!insertmacro MUI_PAGE_INSTFILES
!insertmacro MUI_PAGE_FINISH
!insertmacro MUI_UNPAGE_CONFIRM
!insertmacro MUI_UNPAGE_INSTFILES
!insertmacro MUI_LANGUAGE "English"
Var UpdatePID
Var HadPrevious
Function .onInit
  ${GetParameters} $R0
  ${GetOptions} $R0 "/UPDATEPID=" $UpdatePID
  StrCmp $UpdatePID "" ready
  System::Call 'kernel32::OpenProcess(i 0x00100000, i 0, i $UpdatePID) p .r1'
  StrCmp $1 0 ready
  System::Call 'kernel32::WaitForSingleObject(p r1, i 120000) i .r2'
  System::Call 'kernel32::CloseHandle(p r1)'
  StrCmp $2 0 ready
  Abort "Traziel did not close. Please try updating again."
  ready:
FunctionEnd
Section "Traziel"
  SetOutPath "$INSTDIR"
  ClearErrors
  File /oname=traziel.next.exe "@STAGE@\traziel.exe"
  IfErrors install_failed
  StrCpy $HadPrevious 0
  IfFileExists "$INSTDIR\traziel.exe" 0 replace_binary
  Delete "$INSTDIR\traziel.previous.exe"
  ClearErrors
  Rename "$INSTDIR\traziel.exe" "$INSTDIR\traziel.previous.exe"
  IfErrors install_failed
  StrCpy $HadPrevious 1
  replace_binary:
  ClearErrors
  Rename "$INSTDIR\traziel.next.exe" "$INSTDIR\traziel.exe"
  IfErrors rollback_binary
  File "@STAGE@\native-install.json"
  File /r "@STAGE@\licenses"
  WriteUninstaller "$INSTDIR\Uninstall.exe"
  WriteRegStr HKCU "Software\Traziel" "InstallDir" "$INSTDIR"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Traziel" "DisplayName" "Traziel"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Traziel" "DisplayVersion" "@VERSION@"
  WriteRegStr HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Traziel" "UninstallString" '"$INSTDIR\Uninstall.exe"'
  CreateShortcut "$SMPROGRAMS\Traziel.lnk" "$INSTDIR\traziel.exe"
  CreateShortcut "$DESKTOP\Traziel.lnk" "$INSTDIR\traziel.exe"
  Delete "$INSTDIR\traziel.previous.exe"
  Goto install_done
  rollback_binary:
  StrCmp $HadPrevious 1 0 install_failed
  Rename "$INSTDIR\traziel.previous.exe" "$INSTDIR\traziel.exe"
  install_failed:
  Delete "$INSTDIR\traziel.next.exe"
  MessageBox MB_ICONSTOP "Traziel could not be updated. The previous executable was retained. Close other Traziel processes and try again."
  Abort
  install_done:
SectionEnd
Function .onInstFailed
  StrCmp $UpdatePID "" failed_done
  IfFileExists "$INSTDIR\traziel.exe" 0 failed_done
  Exec '"$INSTDIR\traziel.exe"'
  failed_done:
FunctionEnd
Function .onInstSuccess
  StrCmp $UpdatePID "" done
  Exec '"$INSTDIR\traziel.exe"'
  done:
FunctionEnd
Section "Uninstall"
  Delete "$SMPROGRAMS\Traziel.lnk"
  Delete "$DESKTOP\Traziel.lnk"
  Delete "$INSTDIR\traziel.exe"
  Delete "$INSTDIR\native-install.json"
  Delete "$INSTDIR\Uninstall.exe"
  RMDir /r "$INSTDIR\licenses"
  RMDir "$INSTDIR"
  DeleteRegKey HKCU "Software\Traziel"
  DeleteRegKey HKCU "Software\Microsoft\Windows\CurrentVersion\Uninstall\Traziel"
SectionEnd
