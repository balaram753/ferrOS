$ErrorActionPreference = "Stop"

function Invoke-FerrosCase {
    param(
        [string]$Name,
        [string[]]$CargoArgs,
        [int]$ExpectedExit,
        [string[]]$RequiredPatterns
    )

    Write-Host "=== Running $Name ==="
    $prevPref = $ErrorActionPreference
    $ErrorActionPreference = "Continue"
    $output = (& cargo run @CargoArgs 2>&1 | Out-String)
    $exitCode = $LASTEXITCODE
    $ErrorActionPreference = $prevPref
    Write-Host $output
    Write-Host "Exit code: $exitCode (expected $ExpectedExit)"

    if ($exitCode -eq 124) {
        throw "FAIL [$Name]: QEMU timed out (exit code 124)"
    }
    if ($exitCode -ne $ExpectedExit) {
        throw "FAIL [$Name]: unexpected exit code $exitCode (expected $ExpectedExit)"
    }
    foreach ($pat in $RequiredPatterns) {
        if ($output -notmatch [regex]::Escape($pat)) {
            throw "FAIL [$Name]: missing expected output '$pat'"
        }
    }
    Write-Host "PASS [$Name]`n"
}

Write-Host "=== Running host-unit-tests ==="
$prevPref = $ErrorActionPreference
$ErrorActionPreference = "Continue"
$hostOut = (& cargo test --target x86_64-pc-windows-msvc 2>&1 | Out-String)
$hostExit = $LASTEXITCODE
$ErrorActionPreference = $prevPref
Write-Host $hostOut
if ($hostExit -ne 0) {
    throw "FAIL [host-unit-tests]: exit code $hostExit"
}
Write-Host "PASS [host-unit-tests]`n"

Invoke-FerrosCase -Name "stage1-normal" -CargoArgs @("--features", "test-stage1") -ExpectedExit 0 -RequiredPatterns @(
    ".data check = 0xcafebabe",
    ".bss  check = 0x00000000",
    "Stage 1 (boot + UART + print + panic + fault dump): PASS"
)

Invoke-FerrosCase -Name "stage1-bss-poison" -CargoArgs @("--features", "test-stage1,test-bss-poison") -ExpectedExit 0 -RequiredPatterns @(
    ".data check = 0xcafebabe",
    ".bss  check = 0x00000000",
    "Stage 1 (boot + UART + print + panic + fault dump): PASS"
)

Invoke-FerrosCase -Name "stage1-hardfault" -CargoArgs @("--features", "test-hardfault") -ExpectedExit 1 -RequiredPatterns @(
    "CFSR: 0x00010000",
    "HFSR: 0x40000000",
    "UNDEFINSTR"
)

Invoke-FerrosCase -Name "stage1-panic" -CargoArgs @("--features", "test-panic") -ExpectedExit 1 -RequiredPatterns @(
    "[KERNEL PANIC]",
    "deliberate test-panic"
)

Invoke-FerrosCase -Name "stage2" -CargoArgs @("--features", "test-stage2") -ExpectedExit 0 -RequiredPatterns @(
    "CCR.STKALIGN=true, pre-start PRIMASK=1, scheduler_started=false",
    "Exception priorities: SVCall=0x40, SysTick=0xc0, PendSV=0xe0",
    "Voluntary yield order check (len=6): PASS",
    "Task-exit handler count = 1 (expected 1): PASS",
    "Preemptive switches: total=",
    "Completed check loops:",
    "Stage 2 (context switch + round-robin): PASS"
)

Invoke-FerrosCase -Name "stage3" -CargoArgs @("--features", "test-stage3") -ExpectedExit 0 -RequiredPatterns @(
    "Test 2 (high prio preempt on resume): PASS",
    "Test 3 (low prio starved while high ready): PASS",
    "Test 4 (equal-prio RR within 1 slice): PASS",
    "Test 5 (preempted task stays at front): PASS",
    "Test 5b (expire+suspend clears flag & refills slice on resume): PASS",
    "Test 6 (IRQ resume preempts on ISR return): PASS",
    "Test 7 (suspend/double-resume/set_priority): PASS",
    "Test 8 (idle iterations",
    "Stage 3 (32-level priority scheduler): PASS"
)

Invoke-FerrosCase -Name "stage4" -CargoArgs @("--features", "test-stage4") -ExpectedExit 0 -RequiredPatterns @(
    "SysTick: cpu_clock=12500000 Hz, tick_rate=1000 Hz, reload=12499",
    "Test 2 (sleep(n) never short): PASS",
    "Test 3a (sleep_until 1000 periods exact:",
    "Test 3b (plain sleep drifts:",
    "Test 4 (sleep & sleep_until across u32::MAX wrap): PASS",
    "Test 5 (same-tick wake in priority order [3, 7, 12]): PASS",
    "Test 6 (high slept -> low ran",
    "Test 7 (missed deadline reported without blocking): PASS",
    "Test 8 (suspend/resume before & after sleep deadline): PASS",
    "Stage 4 (time, delay list, sleep/sleep_until): PASS"
)

Invoke-FerrosCase -Name "stage4-sleep-isr-panic" -CargoArgs @("--features", "test-stage4,test-sleep-isr") -ExpectedExit 1 -RequiredPatterns @(
    "[KERNEL PANIC]",
    "cannot block/sleep inside an ISR"
)

Invoke-FerrosCase -Name "stage4-sleep-crit-panic" -CargoArgs @("--features", "test-stage4,test-sleep-crit") -ExpectedExit 1 -RequiredPatterns @(
    "[KERNEL PANIC]",
    "cannot block/sleep inside a critical section"
)

Invoke-FerrosCase -Name "stage4-sleep-idle-panic" -CargoArgs @("--features", "test-stage4,test-sleep-idle") -ExpectedExit 1 -RequiredPatterns @(
    "[KERNEL PANIC]",
    "idle task cannot block/sleep"
)

Invoke-FerrosCase -Name "stage5a" -CargoArgs @("--features", "test-stage5a") -ExpectedExit 0 -RequiredPatterns @(
    "Clock measurement: 6,250,000 instrs = 200 ticks",
    "Test 12 (Timer0 lost-wakeup sweep for Sem/Queue/Event): PASS",
    "Test 2 (waiters wake prio order + FIFO equals [B,D,A,C]): PASS",
    "Test 3 (direct handoff prevents stealing & max bound): PASS",
    "Test 4 (timeouts never early & removed from both lists): PASS",
    "Test 5 (same-tick signal vs timeout race, both orders): PASS",
    "Test 6 (3 producers, 2 consumers, 10000 items): PASS",
    "Test 7 (queue full/empty, timeout returns item, drop): PASS",
    "Test 8 (event flags any/all/clear & multi-wake): PASS",
    "Test 9 (ISR give/send/set wakes high task): PASS",
    "Test 10 (suspend+resume on forever Sem/Queue/Event): PASS",
    "Test 11 (suspended timeout + give does not lose token): PASS",
    "Stage 5A (WaitQueue, Semaphore, Queue, EventFlags): PASS"
)

Invoke-FerrosCase -Name "stage5a-suspend-crit-panic" -CargoArgs @("--features", "test-stage5a,test-suspend-crit") -ExpectedExit 1 -RequiredPatterns @(
    "[KERNEL PANIC]",
    "cannot suspend running task inside a critical section"
)

Invoke-FerrosCase -Name "stage5b" -CargoArgs @() -ExpectedExit 0 -RequiredPatterns @(
    "Test 1 (PI ON: high task wait =",
    "Test 2 (3-task, 2-mutex PI chain -> prio 3): PASS",
    "Test 3 (2 mutexes unlocked in both orders): PASS",
    "Test 4 (waiter timeout drops chain priorities): PASS",
    "Test 5 (set_priority on owner/waiter/boosted): PASS",
    "Test 7 (suspended owner & suspended waiter): PASS",
    "Test 8 (5 tasks, 3 mutexes, 10000 locks, exact counters): PASS",
    "Stage 5B (Mutex with Priority Inheritance): PASS"
)

Invoke-FerrosCase -Name "stage5b-no-pi" -CargoArgs @("--features", "test-no-pi") -ExpectedExit 0 -RequiredPatterns @(
    "Test 1 (PI OFF: high task wait ="
)

Invoke-FerrosCase -Name "stage5b-self-lock" -CargoArgs @("--features", "test-self-lock") -ExpectedExit 1 -RequiredPatterns @(
    "[KERNEL PANIC]",
    "Mutex self-lock detected: task"
)

Invoke-FerrosCase -Name "stage5b-deadlock" -CargoArgs @("--features", "test-deadlock") -ExpectedExit 1 -RequiredPatterns @(
    "[KERNEL PANIC]",
    "Mutex deadlock cycle detected: task"
)

Invoke-FerrosCase -Name "stage5b-mutex-exit" -CargoArgs @("--features", "test-mutex-exit") -ExpectedExit 1 -RequiredPatterns @(
    "[KERNEL PANIC]",
    "exited while holding a mutex"
)

Write-Host "ALL TESTS PASSED"
