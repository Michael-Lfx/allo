param([switch]$Encrypt)
$ErrorActionPreference = 'Stop'
$openssl = "$env:ProgramFiles/Git/mingw64/bin/openssl.exe"
$cert = "$env:RUNNER_TEMP/recipient.pem"
if (!$Encrypt) {
    $der = [Convert]::FromBase64String($env:RECIPIENT)
    $x509 = [Security.Cryptography.X509Certificates.X509CertificateLoader]::LoadCertificate($der)
    $key = [Security.Cryptography.X509Certificates.RSACertificateExtensions]::GetRSAPublicKey($x509)
    if (!$key -or $key.KeySize -lt 3072 -or $x509.NotBefore -gt (Get-Date) -or $x509.NotAfter -lt (Get-Date)) {
        throw 'Supply a current RSA public certificate of at least 3072 bits'
    }
    $x509.ExportCertificatePem() | Set-Content $cert -Encoding ascii
    & $openssl version
    if ($LASTEXITCODE) { throw 'OpenSSL unavailable' }
    return
}
function Protect-Artifact($Name, $Digest, $OutputName) {
    $file = Join-Path "$env:RUNNER_TEMP/flowy" $Name
    if ((Get-FileHash -LiteralPath $file).Hash -ne $Digest) { throw 'Artifact changed after validation' }
    $encrypted = Join-Path $env:RUNNER_TEMP $OutputName
    & $openssl cms -encrypt -binary -aes-256-gcm -outform DER -in $file -out $encrypted -recip $cert
    if ($LASTEXITCODE -or (Get-Item $encrypted).Length -le 0) { throw 'Encryption failed' }
}
Protect-Artifact $env:VERIFIED_INPUT $env:EXPECTED_HASH FlowyPreview.cms
Protect-Artifact $env:VERIFIED_ZIP $env:EXPECTED_ZIP_HASH FlowyPreview.zip.cms
