param(
    [Parameter(Mandatory = $true)]
    [string]$ElfPath
)

$wslElf = (wsl -e wslpath -u $ElfPath).Trim()
if ($LASTEXITCODE -ne 0 -or [string]::IsNullOrWhiteSpace($wslElf)) {
    Write-Error "Failed to convert ELF path with wslpath: $ElfPath"
    exit 1
}

wsl -e timeout 10s qemu-system-arm -M lm3s6965evb -cpu cortex-m3 -nographic -semihosting-config enable=on,target=native -icount shift=5,sleep=off -kernel $wslElf
exit $LASTEXITCODE
