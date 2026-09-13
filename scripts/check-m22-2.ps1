[CmdletBinding()]
param(
    [string] $CoreSpecRoot = "D:\code\spec",
    [string] $ThreadsSpecRoot,
    [ValidateRange(1, 1000)][int] $StressRounds = 20
)

$ErrorActionPreference = "Stop"
Set-StrictMode -Version Latest
# Share the locked serial full gates; retain M22.1 defaults and separate its reports.
& (Join-Path $PSScriptRoot "check-m22-1.ps1") -Checkpoint "M22.2" `
    -CoreSpecRoot $CoreSpecRoot -ThreadsSpecRoot $ThreadsSpecRoot -StressRounds $StressRounds
