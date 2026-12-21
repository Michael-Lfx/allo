$ErrorActionPreference = 'Stop'
Set-Location "$env:GITHUB_WORKSPACE/flowy18_wip"
$dir = "$env:RUNNER_TEMP/flowy"
$env:CARGO_TARGET_DIR = "$env:RUNNER_TEMP/build"
# Share the dependency graph between all four binaries. Avoid repeating
# cross-crate LTO for each PR link. Dispatch uses the unmodified release profile.
if ($env:GITHUB_EVENT_NAME -eq 'pull_request') {
    $env:CARGO_PROFILE_RELEASE_LTO = 'off'
    $env:CARGO_PROFILE_RELEASE_CODEGEN_UNITS = '16'
}
# Reserve the first 100 revisions for early portable test builds.
$build = 100 + [int]$env:GITHUB_RUN_NUMBER
if ($build -lt 1 -or $build -gt 65535) { throw 'Windows build revision out of range' }
foreach ($channel in 'Preview','Stable') {
    $env:FLOWY_WINDOWS_CHANNEL = $channel.ToLowerInvariant()
    $previous = $null
    foreach ($rev in ($build - 1),$build) {
        $env:FLOWY_WINDOWS_BUILD = "$rev"
        cargo build --locked --release -p flowy-desktop --bin flowy-app
        if ($LASTEXITCODE) { throw "Build failed for $channel" }
        $exe = "$env:CARGO_TARGET_DIR/release/flowy-app.exe"
        $version = (Get-Item $exe).VersionInfo.FileVersion
        if (([version]$version).Revision -ne $rev) { throw 'Build revision mismatch' }
        $hash = (Get-FileHash $exe).Hash
        if ($hash -eq $previous) { throw 'Expected distinct binaries' }
        $previous = $hash
        $p = & ./scripts/package-windows.ps1 -Channel $channel -Compiler $env:NSIS -InputExe $exe -PackageVersion $version -OutputDirectory $dir -ExpectedSha256 $hash
        if ($p.Architecture -ne 'x64' -or $p.Subsystem -ne 'Windows GUI' -or !$p.Imports) {
            throw 'Expected a verified Windows x64 GUI package'
        }
        "$channel Release $rev $($p.Subsystem) toolset=$($p.Toolset) imports=$($p.Imports -join ',')"
        $p.Runtime | ConvertTo-Json -Depth 4
        "$channel $version x64 $env:GITHUB_SHA payload=$hash $($p.OutputName) sha256=$($p.OutputSha256) $($p.ZipName) sha256=$($p.ZipSha256)" |
            Tee-Object -FilePath $env:GITHUB_STEP_SUMMARY -Append
        if ($rev -eq $build -and $channel -eq 'Preview') {
            "VERIFIED_INPUT=$($p.OutputName)" >> $env:GITHUB_ENV
            "EXPECTED_HASH=$($p.OutputSha256)" >> $env:GITHUB_ENV
            "VERIFIED_ZIP=$($p.ZipName)" >> $env:GITHUB_ENV
            "EXPECTED_ZIP_HASH=$($p.ZipSha256)" >> $env:GITHUB_ENV
        }
    }
}
