$ErrorActionPreference = 'Stop'
$exe = $env:TERMIAN_UPDATE_EXE
$stage = $env:TERMIAN_UPDATE_STAGE
$new = [IO.Path]::Combine($stage, 'new.exe')
$old = [IO.Path]::Combine($stage, [IO.Path]::GetRandomFileName())
$restart = $env:TERMIAN_UPDATE_RESTART -eq '1'

function Start-Termian {
    $info = [Diagnostics.ProcessStartInfo]::new($exe)
    $info.UseShellExecute = $false
    $info.WorkingDirectory = [IO.Path]::GetDirectoryName($exe)
    foreach ($name in @($info.EnvironmentVariables.Keys)) {
        if ($name -like 'TERMIAN_UPDATE_*') { $info.EnvironmentVariables.Remove($name) }
    }
    [void][Diagnostics.Process]::Start($info)
}

function Test-Package($path) {
    $hash = [Security.Cryptography.SHA256]::Create()
    $stream = [IO.File]::OpenRead($path)
    try {
        return [BitConverter]::ToString($hash.ComputeHash($stream)).Replace('-', '') -eq $env:TERMIAN_UPDATE_SHA256
    } finally {
        $stream.Dispose()
        $hash.Dispose()
    }
}

$installed = $false
$exited = $false
try {
    try {
        $parent = [Diagnostics.Process]::GetProcessById([int]$env:TERMIAN_UPDATE_PID)
    } catch [ArgumentException] {
        $parent = $null
    }
    if ($parent -and !$parent.WaitForExit(60000)) { throw $env:TERMIAN_UPDATE_BUSY }
    $exited = $true
    $delays = 50, 100, 200, 400, 800, 1000, 1000, 1000, 1000
    for ($i = 0; ; $i++) {
        try {
            if (!(Test-Package $new)) { throw $env:TERMIAN_UPDATE_FAILED }
            [IO.File]::Replace($new, $exe, $old)
            break
        } catch {
            $code = $_.Exception.GetBaseException().HResult -band 0xffff
            if ($code -notin 32, 33 -or [IO.File]::Exists($old)) { throw }
            if ($i -ge $delays.Length) { throw $env:TERMIAN_UPDATE_BUSY }
            [Threading.Thread]::Sleep($delays[$i])
        }
    }
    if (!(Test-Package $exe)) { throw $env:TERMIAN_UPDATE_FAILED }
    if ($restart) { Start-Termian }
    $installed = $true
} catch {
    $message = $_.Exception.GetBaseException().Message
    try {
        if ([IO.File]::Exists($old)) {
            if ([IO.File]::Exists($exe)) {
                [IO.File]::Replace($old, $exe, $new)
            } else {
                [IO.File]::Move($old, $exe)
            }
        }
        if ($exited -and $restart) { Start-Termian }
    } catch {
        $message += [Environment]::NewLine + $_.Exception.GetBaseException().Message
        if ([IO.File]::Exists($old)) { $message += [Environment]::NewLine + $old }
    }
    Add-Type -AssemblyName System.Windows.Forms
    [void][Windows.Forms.MessageBox]::Show($message, $env:TERMIAN_UPDATE_FAILED)
    exit 1
} finally {
    if ($installed) { [IO.File]::Delete($old) }
    [IO.File]::Delete($new)
    if (![IO.File]::Exists($old)) { [IO.Directory]::Delete($stage) }
}
