#Requires -Version 7.4
# Build a signed desktop MSIX using a key in the runner account's certificate store.
$ErrorActionPreference = 'Stop'
$PSNativeCommandUseErrorActionPreference = $true
if (-not $IsWindows -or [Runtime.InteropServices.RuntimeInformation]::OSArchitecture -ne 'X64') {
    throw 'Run on native x64 Windows.'
}
$thumbprint = $env:MAGE_WINDOWS_CERT_SHA1
if ($thumbprint -notmatch '^[0-9a-fA-F]{40}$') {
    throw 'Set MAGE_WINDOWS_CERT_SHA1 to the signing certificate thumbprint.'
}
$cert = Get-Item -LiteralPath "Cert:\CurrentUser\My\$thumbprint"
if (-not $cert.HasPrivateKey) { throw 'The signing key is unavailable.' }

function Sign-PackageFile([string]$Path) {
    signtool.exe sign /sha1 $thumbprint /fd SHA256 /tr http://timestamp.digicert.com /td SHA256 $Path
    signtool.exe verify /pa /all /tw /v $Path
}

Push-Location "$PSScriptRoot\.."
$work = [IO.Directory]::CreateTempSubdirectory('mage-assist-').FullName
try {
    python packaging/assist_native.py $work x86_64-pc-windows-msvc
    $version = Get-Content -Raw -LiteralPath "$work\version"
    $payload = "$work\payload"
    [xml]$manifest = Get-Content -Raw packaging/assist-windows/AppxManifest.xml
    $manifest.Package.Identity.SetAttribute('Publisher', $cert.Subject)
    # Use a nonzero first field even for pre-1.0 releases.
    $manifest.Package.Identity.SetAttribute('Version', "1.$version")
    $manifest.Save("$payload\AppxManifest.xml")

    Add-Type -AssemblyName System.Drawing
    New-Item -ItemType Directory -Path "$payload\Assets" | Out-Null
    $icon = [Drawing.Image]::FromFile((Resolve-Path assets/icon-512.png).Path)
    try {
        $sizes = @{ StoreLogo = 50; Small = 44; Medium = 150 }
        foreach ($logo in $sizes.Keys) {
            $size = $sizes[$logo]
            $bitmap = [Drawing.Bitmap]::new($icon, $size, $size)
            try {
                $bitmap.Save("$payload\Assets\$logo.png", [Drawing.Imaging.ImageFormat]::Png)
            } finally {
                $bitmap.Dispose()
            }
        }
    } finally {
        $icon.Dispose()
    }

    Sign-PackageFile "$payload\mage.exe"
    $name = "mage-assist-$version-x86_64-pc-windows-msvc.msix"
    $package = "$work\$name"
    makeappx.exe pack /d $payload /p $package
    Sign-PackageFile $package

    $output = New-Item -ItemType Directory -Path dist/assist-native
    Copy-Item $package, "$payload\THIRD-PARTY-NOTICES", "$payload\sbom.cdx.json" -Destination $output.FullName
    $hash = (Get-FileHash -Algorithm SHA256 $package).Hash.ToLowerInvariant()
    Set-Content -Encoding ascii -Path "$output\$name.sha256" -Value "$hash  $name"
} finally {
    Remove-Item -LiteralPath $work -Recurse -Force
    Pop-Location
}
