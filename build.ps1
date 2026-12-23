# Сборка, затем замена рабочего topbar.exe в корне проекта и перезапуск.
# GNU-тулчейну нужен dlltool, он лежит внутри rustup, но не в PATH.
$tc = "$env:USERPROFILE\.rustup\toolchains\stable-x86_64-pc-windows-gnu\lib\rustlib\x86_64-pc-windows-gnu\bin\self-contained"
$env:Path = "$env:USERPROFILE\.cargo\bin;$tc;$env:Path"
Set-Location $PSScriptRoot
cargo build --release @args
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }

$name = 'topbar'
$exe = Join-Path $PSScriptRoot "$name.exe"
# Закрыть работающий экземпляр штатно (WM_CLOSE): панель снимает резерв места у края экрана.
Add-Type -Namespace Build -Name Win -MemberDefinition @'
[DllImport("user32.dll", CharSet = CharSet.Unicode)] public static extern IntPtr FindWindowEx(IntPtr p, IntPtr a, string c, string t);
[DllImport("user32.dll")] public static extern bool PostMessage(IntPtr h, uint m, IntPtr w, IntPtr l);
'@
$running = @(Get-Process $name -ErrorAction SilentlyContinue)
if ($running.Count -gt 0) {
    $h = [IntPtr]::Zero
    while (($h = [Build.Win]::FindWindowEx([IntPtr]::Zero, $h, 'TopbarWindow', [NullString]::Value)) -ne [IntPtr]::Zero) {
        [Build.Win]::PostMessage($h, 0x0010, [IntPtr]::Zero, [IntPtr]::Zero) | Out-Null
    }
    $running | Wait-Process -Timeout 5 -ErrorAction SilentlyContinue
    Get-Process $name -ErrorAction SilentlyContinue | Stop-Process -Force
}
Copy-Item (Join-Path $PSScriptRoot "target\release\$name.exe") $exe -Force
Start-Process $exe
"Запущен $exe"
