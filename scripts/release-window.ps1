# scripts/release.mjs in a window of its own, for an agent with no terminal when no stored passphrase opens the key: Rafael types the update key's passphrase
# there, and it goes nowhere else (docs/release.md, step 4). Waits, and exits with release.mjs's code.
#   pwsh -NoProfile -File scripts\release-window.ps1 <release.mjs's arguments>
# After a failure (a mistyped passphrase) the window offers another try. Closing it gives up.
$ErrorActionPreference = 'Stop'
if (-not $env:RELEASE_WINDOW_ARGS) {
    if (-not $args) { throw 'usage: release-window.ps1 <the arguments of scripts/release.mjs>' }
    $env:RELEASE_WINDOW_ARGS = ConvertTo-Json @($args) -Compress
    try {
        $window = Start-Process pwsh -ArgumentList '-NoProfile', '-File', "`"$PSCommandPath`"" -WorkingDirectory $PWD -Wait -PassThru
    } finally { $env:RELEASE_WINDOW_ARGS = $null }
    exit $window.ExitCode
}
$list = @(ConvertFrom-Json $env:RELEASE_WINDOW_ARGS)
$Host.UI.RawUI.WindowTitle = 'Live6ix release: the update key''s passphrase'
while ($true) {
    node "$PSScriptRoot\release.mjs" @list
    if ($LASTEXITCODE -eq 0) { exit 0 }
    $code = $LASTEXITCODE
    if ((Read-Host "Failed with code $code. Enter tries again, q gives up") -eq 'q') { exit $code }
}
