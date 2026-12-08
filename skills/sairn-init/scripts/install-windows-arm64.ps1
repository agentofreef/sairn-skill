#Requires -Version 5.1
[CmdletBinding()]
param([switch] $Install)

. "$PSScriptRoot\install-windows.ps1" @PSBoundParameters
