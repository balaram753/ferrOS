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
$hostOut = (& cargo test --lib --target x86_64-pc-windows-msvc 2>&1 | Out-String)
$hostExit = $LASTEXITCODE
$ErrorActionPreference = $prevPref
Write-Host $hostOut
if ($hostExit -ne 0) {
    throw "FAIL [host-unit-tests]: exit code $hostExit"
}
Write-Host "PASS [host-unit-tests]`n"

foreach ($profile in @("dev", "release")) {
    [string[]]$profArgs = if ($profile -eq "release") { @("--release") } else { @() }
    Write-Host "==================== PROFILE: $profile ===================="

    Invoke-FerrosCase -Name "$profile/stage1-normal" -CargoArgs ($profArgs + @("--features", "test-stage1")) -ExpectedExit 0 -RequiredPatterns @(
        ".data check = 0xcafebabe",
        ".bss  check = 0x00000000",
        "Stage 1 (boot + UART + print + panic + fault dump): PASS"
    )

    Invoke-FerrosCase -Name "$profile/stage1-bss-poison" -CargoArgs ($profArgs + @("--features", "test-stage1,test-bss-poison")) -ExpectedExit 0 -RequiredPatterns @(
        ".data check = 0xcafebabe",
        ".bss  check = 0x00000000",
        "Stage 1 (boot + UART + print + panic + fault dump): PASS"
    )

    Invoke-FerrosCase -Name "$profile/stage1-hardfault" -CargoArgs ($profArgs + @("--features", "test-hardfault")) -ExpectedExit 1 -RequiredPatterns @(
        "CFSR: 0x00010000",
        "HFSR: 0x40000000",
        "UNDEFINSTR"
    )

    Invoke-FerrosCase -Name "$profile/stage1-panic" -CargoArgs ($profArgs + @("--features", "test-panic")) -ExpectedExit 1 -RequiredPatterns @(
        "[KERNEL PANIC]",
        "deliberate test-panic"
    )

    Invoke-FerrosCase -Name "$profile/stage2" -CargoArgs ($profArgs + @("--features", "test-stage2")) -ExpectedExit 0 -RequiredPatterns @(
        "CCR.STKALIGN=true, pre-start PRIMASK=1, scheduler_started=false",
        "Exception priorities: SVCall=0x40, SysTick=0xc0, PendSV=0xe0",
        "Voluntary yield order check (len=6): PASS",
        "Task-exit handler count = 1 (expected 1): PASS",
        "Preemptive switches: total=",
        "Completed check loops:",
        "Stage 2 (context switch + round-robin): PASS"
    )

    Invoke-FerrosCase -Name "$profile/stage3" -CargoArgs ($profArgs + @("--features", "test-stage3")) -ExpectedExit 0 -RequiredPatterns @(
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

    Invoke-FerrosCase -Name "$profile/stage4" -CargoArgs ($profArgs + @("--features", "test-stage4")) -ExpectedExit 0 -RequiredPatterns @(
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

    Invoke-FerrosCase -Name "$profile/stage4-sleep-isr-panic" -CargoArgs ($profArgs + @("--features", "test-stage4,test-sleep-isr")) -ExpectedExit 1 -RequiredPatterns @(
        "[KERNEL PANIC]",
        "cannot block/sleep inside an ISR"
    )

    Invoke-FerrosCase -Name "$profile/stage4-sleep-crit-panic" -CargoArgs ($profArgs + @("--features", "test-stage4,test-sleep-crit")) -ExpectedExit 1 -RequiredPatterns @(
        "[KERNEL PANIC]",
        "cannot block/sleep inside a critical section"
    )

    Invoke-FerrosCase -Name "$profile/stage4-sleep-idle-panic" -CargoArgs ($profArgs + @("--features", "test-stage4,test-sleep-idle")) -ExpectedExit 1 -RequiredPatterns @(
        "[KERNEL PANIC]",
        "idle task cannot block/sleep"
    )

    Invoke-FerrosCase -Name "$profile/stage5a" -CargoArgs ($profArgs + @("--features", "test-stage5a")) -ExpectedExit 0 -RequiredPatterns @(
        "Clock measurement: 6,250,000 instrs = 200 ticks",
        "Test 12 (1-cycle sweep:",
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

    Invoke-FerrosCase -Name "$profile/stage5a-suspend-crit-panic" -CargoArgs ($profArgs + @("--features", "test-stage5a,test-suspend-crit")) -ExpectedExit 1 -RequiredPatterns @(
        "[KERNEL PANIC]",
        "cannot suspend running task inside a critical section"
    )

    Invoke-FerrosCase -Name "$profile/stage5b" -CargoArgs ($profArgs + @("--features", "test-stage5b")) -ExpectedExit 0 -RequiredPatterns @(
        "Test 0 (pending IRQ at start() wakes high task): PASS",
        "Test 1 (PI ON: high task wait =",
        "Test 2 (3-task, 2-mutex PI chain -> prio 3): PASS",
        "Test 3 (2 mutexes unlocked in both orders): PASS",
        "Test 4 (waiter timeout drops chain priorities): PASS",
        "Test 5 (set_priority on owner/waiter/boosted): PASS",
        "Test 7 (suspended owner & suspended waiter): PASS",
        "Test 8 (contended stress:",
        "Stage 5B (Mutex with Priority Inheritance): PASS"
    )

    Invoke-FerrosCase -Name "$profile/stage5b-no-pi" -CargoArgs ($profArgs + @("--features", "test-stage5b,test-no-pi")) -ExpectedExit 0 -RequiredPatterns @(
        "Test 1 (PI OFF: high task wait ="
    )

    Invoke-FerrosCase -Name "$profile/stage5b-self-lock" -CargoArgs ($profArgs + @("--features", "test-stage5b,test-self-lock")) -ExpectedExit 1 -RequiredPatterns @(
        "[KERNEL PANIC]",
        "Mutex self-lock detected: task"
    )

    Invoke-FerrosCase -Name "$profile/stage5b-deadlock" -CargoArgs ($profArgs + @("--features", "test-stage5b,test-deadlock")) -ExpectedExit 1 -RequiredPatterns @(
        "[KERNEL PANIC]",
        "Mutex deadlock cycle detected: task"
    )

    Invoke-FerrosCase -Name "$profile/stage5b-mutex-exit" -CargoArgs ($profArgs + @("--features", "test-stage5b,test-mutex-exit")) -ExpectedExit 1 -RequiredPatterns @(
        "[KERNEL PANIC]",
        "exited while holding a mutex"
    )

    Invoke-FerrosCase -Name "$profile/stage5b-avail-crit" -CargoArgs ($profArgs + @("--features", "test-stage5b,test-avail-crit")) -ExpectedExit 1 -RequiredPatterns @(
        "[KERNEL PANIC]",
        "cannot block/sleep inside a critical section"
    )

    Invoke-FerrosCase -Name "$profile/stage5b-avail-isr" -CargoArgs ($profArgs + @("--features", "test-stage5b,test-avail-isr")) -ExpectedExit 1 -RequiredPatterns @(
        "[KERNEL PANIC]",
        "cannot block/sleep inside an ISR"
    )

    Invoke-FerrosCase -Name "$profile/stage6" -CargoArgs ($profArgs + @("--features", "test-stage6")) -ExpectedExit 0 -RequiredPatterns @(
        "Test 2 (one-shot fires once, never early): PASS",
        "Test 3 (periodic 1000 expiries,",
        "Test 4 (same-tick timers run in FIFO order [A,B,C]): PASS",
        "Test 5 (starting sooner timer wakes timer task early): PASS",
        "Test 6 (stop/reset/change_period, stop_between=",
        "Test 7 (callback restarts/stops/deletes own timer): PASS",
        "Test 8 (slow callback missed=",
        "Test 9 (ISR start/stop/reset & sweep before=",
        "Test 10 (pool full & stale handle rejected): PASS",
        "Test 11 (timers across u32::MAX wrap): PASS",
        "Stage 6 (software timers): PASS"
    )

    Invoke-FerrosCase -Name "$profile/stage6-block-cb-panic" -CargoArgs ($profArgs + @("--features", "test-stage6,test-timer-block-cb")) -ExpectedExit 1 -RequiredPatterns @(
        "[KERNEL PANIC]",
        "cannot block inside a timer callback"
    )

    Invoke-FerrosCase -Name "$profile/stage7" -CargoArgs ($profArgs + @("--features", "test-stage7")) -ExpectedExit 0 -RequiredPatterns @(
        "Test 7 (no false alarms,",
        "idle_guard_checks=",
        "MPU readback OK): PASS",
        "Test 8 (switch cost, QEMU -icount shift=5, not real hardware cycles):",
        "Stage 7 (MPU stack protection): PASS"
    )

    Invoke-FerrosCase -Name "$profile/stage7-mpu-recursion" -CargoArgs ($profArgs + @("--features", "test-mpu-recursion")) -ExpectedExit 1 -RequiredPatterns @(
        "STACK OVERFLOW: task 0"
    )

    Invoke-FerrosCase -Name "$profile/stage7-mpu-auto" -CargoArgs ($profArgs + @("--features", "test-mpu-auto")) -ExpectedExit 1 -RequiredPatterns @(
        "STACK OVERFLOW: task 0"
    )

    Invoke-FerrosCase -Name "$profile/stage7-mpu-mstkerr" -CargoArgs ($profArgs + @("--features", "test-mpu-mstkerr")) -ExpectedExit 1 -RequiredPatterns @(
        "STACK OVERFLOW: task 0",
        "MSTKERR",
        "PC: unavailable (MSTKERR)"
    )

    Invoke-FerrosCase -Name "$profile/stage7-mpu-pendsv" -CargoArgs ($profArgs + @("--features", "test-mpu-pendsv")) -ExpectedExit 1 -RequiredPatterns @(
        "STACK OVERFLOW: task 0",
        "DACCVIOL"
    )

    Invoke-FerrosCase -Name "$profile/stage7-mpu-crit" -CargoArgs ($profArgs + @("--features", "test-mpu-crit")) -ExpectedExit 1 -RequiredPatterns @(
        "STACK OVERFLOW: task 0",
        "FORCED: configurable fault escalated to HardFault"
    )

    Invoke-FerrosCase -Name "$profile/stage7-mpu-jump" -CargoArgs ($profArgs + @("--features", "test-mpu-jump")) -ExpectedExit 1 -RequiredPatterns @(
        "STACK OVERFLOW: task 0 (caught at context switch)"
    )

    Invoke-FerrosCase -Name "$profile/stage7-mpu-msp" -CargoArgs ($profArgs + @("--features", "test-mpu-msp")) -ExpectedExit 1 -RequiredPatterns @(
        "STACK OVERFLOW: MSP"
    )

    Invoke-FerrosCase -Name "$profile/stage7-mpu-msp-isr" -CargoArgs ($profArgs + @("--features", "test-mpu-msp-isr")) -ExpectedExit 1 -RequiredPatterns @(
        "STACK OVERFLOW: MSP"
    )

    Invoke-FerrosCase -Name "$profile/stage8" -CargoArgs ($profArgs + @("--features", "test-stage8")) -ExpectedExit 0 -RequiredPatterns @(
        "=== CPU & STACK STATS",
        "Test 1 (50/30/20 load:",
        "sum=100%): PASS",
        "Test 2 (monotonic across SysTick wrap,",
        "Test 2a (now_cycles across u32::MAX wrap): PASS",
        "Test 2b (higher-prio IRQ 1-cycle sweep, in_window=",
        "Test 3 (mostly sleeping idle=",
        "[POSSIBLE DEADLOCK]",
        "Blocked on semaphore",
        "Test 4 (two tasks on semaphores reported): PASS",
        "Blocked on mutex (owner: task",
        "Test 5 (mutex chain owner=task",
        "Test 6 (no false deadlock on sleep/timer/irq_waiter): PASS",
        "Test 7 (second deadlock report after IRQ wake + reblock",
        "Stage 8 (CPU stats & deadlock report): PASS"
    )

    Invoke-FerrosCase -Name "$profile/stage8-deadlock-panic" -CargoArgs ($profArgs + @("--features", "test-stage8,deadlock-panic")) -ExpectedExit 1 -RequiredPatterns @(
        "[POSSIBLE DEADLOCK]",
        "[KERNEL PANIC]",
        "possible deadlock detected"
    )

    Invoke-FerrosCase -Name "$profile/demo" -CargoArgs $profArgs -ExpectedExit 0 -RequiredPatterns @(
        "ferros v0.1.1 demo complete."
    )

    Invoke-FerrosCase -Name "$profile/example-readme-minimal" -CargoArgs ($profArgs + @("--example", "readme_minimal")) -ExpectedExit 0 -RequiredPatterns @(
        "tick 0: hello 0",
        "tick 20: hello 2"
    )

    Invoke-FerrosCase -Name "$profile/example-blinky" -CargoArgs ($profArgs + @("--example", "blinky")) -ExpectedExit 0 -RequiredPatterns @(
        "blinky example complete."
    )

    Invoke-FerrosCase -Name "$profile/example-producer-consumer" -CargoArgs ($profArgs + @("--example", "producer_consumer")) -ExpectedExit 0 -RequiredPatterns @(
        "producer_consumer example complete (sum=36)."
    )

    Invoke-FerrosCase -Name "$profile/example-priority-inversion" -CargoArgs ($profArgs + @("--example", "priority_inversion")) -ExpectedExit 0 -RequiredPatterns @(
        "Mutex wait (with priority inheritance):",
        "Semaphore wait (no priority inheritance):",
        "priority_inversion example complete."
    )

    Invoke-FerrosCase -Name "$profile/example-stats" -CargoArgs ($profArgs + @("--example", "stats")) -ExpectedExit 0 -RequiredPatterns @(
        "=== CPU & STACK STATS",
        "[POSSIBLE DEADLOCK]",
        "stats example complete."
    )
}

Write-Host "ALL TESTS PASSED"
