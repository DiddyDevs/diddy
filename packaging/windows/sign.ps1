# Signs the given files with signtool when a code-signing certificate is configured,
# otherwise leaves them unsigned and says so.
#
#   WINDOWS_CERT_PFX_BASE64  the .pfx certificate, base64-encoded (secret)
#   WINDOWS_CERT_PASSWORD    the .pfx password (secret)
#   WINDOWS_TIMESTAMP_URL    optional RFC 3161 timestamp server
param(
	[Parameter(Mandatory = $true, ValueFromRemainingArguments = $true)]
	[string[]] $Files
)

$ErrorActionPreference = 'Stop'

if ([string]::IsNullOrEmpty($env:WINDOWS_CERT_PFX_BASE64)) {
	Write-Host 'WINDOWS_CERT_PFX_BASE64 not set, leaving the files unsigned.'
	exit 0
}

$timestamp = $env:WINDOWS_TIMESTAMP_URL
if ([string]::IsNullOrEmpty($timestamp)) { $timestamp = 'http://timestamp.digicert.com' }

# signtool ships with the Windows SDK; use the newest x64 build.
$signtool = Get-ChildItem -Path "${env:ProgramFiles(x86)}\Windows Kits\10\bin" -Recurse -Filter signtool.exe `
	| Where-Object { $_.FullName -match '\\x64\\signtool\.exe$' } `
	| Sort-Object FullName -Descending `
	| Select-Object -First 1
if (-not $signtool) { throw 'signtool.exe not found in the Windows SDK.' }

$pfx = Join-Path ([IO.Path]::GetTempPath()) ("diddy-codesign-" + [guid]::NewGuid() + ".pfx")
try {
	[IO.File]::WriteAllBytes($pfx, [Convert]::FromBase64String($env:WINDOWS_CERT_PFX_BASE64))
	foreach ($file in $Files) {
		& $signtool.FullName sign /fd SHA256 /td SHA256 /tr $timestamp /f $pfx /p $env:WINDOWS_CERT_PASSWORD $file
		if ($LASTEXITCODE -ne 0) { throw "signtool failed for $file" }
		& $signtool.FullName verify /pa $file | Out-Null
		if ($LASTEXITCODE -ne 0) { throw "signature check failed for $file" }
		Write-Host "signed $file"
	}
} finally {
	Remove-Item -Force -ErrorAction SilentlyContinue $pfx
}
