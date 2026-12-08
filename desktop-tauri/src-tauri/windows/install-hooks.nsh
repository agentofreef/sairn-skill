!macro NSIS_HOOK_PREINSTALL
  System::Call 'kernel32::CreateFileW(w "$INSTDIR\.sairn-desktop-installing", i 0x10000, i 0, p 0, i 1, i 0x04000100, p 0) p .r0'
  ${If} $0 = -1
  ${OrIf} $0 = 0
    Abort "Cannot reserve the SAIRN Desktop installation directory."
  ${EndIf}

  ${If} ${Silent}
  ${OrIf} $PassiveMode = 1
    ${If} ${FileExists} "$INSTDIR\${MAINBINARYNAME}.exe"
      SetErrorLevel 1
      Abort "Unattended setup will not replace an existing SAIRN Desktop."
    ${EndIf}
  ${EndIf}
!macroend
