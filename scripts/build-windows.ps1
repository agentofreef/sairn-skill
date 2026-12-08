#Requires -Version 5.1
[CmdletBinding(DefaultParameterSetName = 'Build')]
param(
    [ValidateSet('arm64', 'x64')][string] $Platform,
    [Parameter(Mandatory, ParameterSetName = 'Install')][switch] $Install,
    [Parameter(ParameterSetName = 'Build')][Parameter(Mandatory, ParameterSetName = 'Install')][string] $SourceRoot,
    [string] $ClangCl
)

$options = if ($Install) { @{ Install = $true } } else { @{ BuildOnly = $true } }
if ($PSBoundParameters.ContainsKey('Platform')) { $options.TargetPlatform = $Platform }
if ($PSBoundParameters.ContainsKey('SourceRoot')) { $options.SourceRoot = $SourceRoot }
if ($PSBoundParameters.ContainsKey('ClangCl')) { $options.ClangCl = $ClangCl }
. "$PSScriptRoot\..\skills\sairn-init\scripts\install-windows.ps1" @options
