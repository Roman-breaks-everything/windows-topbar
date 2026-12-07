# Сборка панели. GNU-тулчейну нужен dlltool, он лежит внутри rustup, но не в PATH.
$tc = "$env:USERPROFILE\.rustup\toolchains\stable-x86_64-pc-windows-gnu\lib\rustlib\x86_64-pc-windows-gnu\bin\self-contained"
$env:Path = "$env:USERPROFILE\.cargo\bin;$tc;$env:Path"
Set-Location $PSScriptRoot
cargo build --release @args
