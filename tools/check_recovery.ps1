param(
    [Parameter(Mandatory)][ValidatePattern('^emulator-[0-9]+$')][string]$Serial,
    [string]$Adb = 'adb',
    [ValidateSet('local','web-rule-thirty-four','web-gelbooru','telegram','tato')]
    [string[]]$Sources = @('local','web-rule-thirty-four','web-gelbooru','telegram','tato')
)
$ErrorActionPreference = 'Stop'
$apkDir = Join-Path $PSScriptRoot '../app/build/outputs/apk'
if ((& $Adb -s $Serial shell getprop ro.kernel.qemu).Trim() -ne '1') { throw 'Use a test emulator' }
foreach ($file in 'debug/app-debug.apk','androidTest/debug/app-debug-androidTest.apk') {
    $apk = Join-Path $apkDir $file
    if (!(Test-Path $apk)) { throw "Missing $apk" }
    & $Adb -s $Serial install -r -t $apk
    if ($LASTEXITCODE) { throw "Install failed for $file" }
}
function Invoke-RecoveryCheck([string]$source, [string]$legacy) {
    $run = [Guid]::NewGuid().ToString('N')
    foreach ($phase in 'export','stage','publish','unlock') {
        $output = & $Adb -s $Serial shell am instrument -w -e legacy $legacy -e run $run -e source $source -e phase $phase local.ttlab.gallery.recoveryqa.test/local.ttlab.gallery.GalleryChecks
        if ($LASTEXITCODE -or !($output -match "check=PASS $source $phase")) {
            throw "Recovery check failed for $source ($phase) $output"
        }
        Write-Output "PASS $source $phase (legacy=$legacy)"
    }
}

foreach ($source in $Sources) {
    Invoke-RecoveryCheck $source 'no'
    if ($source -eq 'web-gelbooru') { Invoke-RecoveryCheck $source 'yes' }
}
