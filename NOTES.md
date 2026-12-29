# Embedded Systems & RTOS

---

## 1. What is an Embedded System? (Unit 1, Page 5–12)

An **embedded system** is a small computer built **inside** a larger device to do **one specific job** (or a small fixed set of jobs). It is a mix of:

- **Hardware** (a microcontroller/microprocessor, sensors, buttons, motors, displays)
- **Firmware** (the software permanently stored in Flash/ROM)

**Everyday examples**: washing machine, microwave oven, air conditioner, car ABS brakes, ECG heart monitor, Wi-Fi router, smartwatch.

### Embedded System vs. General-Purpose Computer (Laptop / PC)

| Feature | General-Purpose PC (GPOS) | Embedded System (RTOS / Bare-metal) |
| --- | --- | --- |
| **Purpose** | Runs many changing apps (browser, games, editor) | Does one fixed job (e.g., control a washing machine) |
| **OS** | Always has a big OS (Windows, Linux, macOS) | May have **no OS**, or a tiny **RTOS** |
| **User changes apps?** | Yes — you can install/uninstall programs | No — firmware is pre-programmed and fixed |
| **Main goal** | "Faster is better" (average speed) | **Predictable timing**, low power, low cost, small size |
| **Deadlines** | Not critical (a 1-second lag is annoying, not fatal) | **Time-critical** (a late airbag trigger can be fatal) |

### Types of Real-Time Systems (Page 7 & 84–85)

1. **Hard Real-Time**:
   - **Rule**: *"A late answer is a wrong answer."*
   - Missing a deadline causes **catastrophic failure** (loss of life, hardware damage).
   - No virtual memory or unpredictable delays.
   - **Examples**: Car airbag controller, Anti-lock Braking System (ABS), flight control, pacemaker.
2. **Soft Real-Time**:
   - **Rule**: *"A late answer is still acceptable, though faster is better."*
   - Missing a deadline occasionally lowers quality, but nothing explodes.
   - **Examples**: Audio/video player (a tiny stutter), ATM machine, printer.

### Event-Triggered vs. Time-Triggered (Page 7)

- **Event-triggered**: Work happens when something occurs (e.g., button pressed, packet arrives).
- **Time-triggered**: Work happens on a fixed, pre-planned clock schedule (e.g., read sensor every 10 ms).

---

## 2. Why Not Just a `while(1)` Loop? (Unit 3, Page 60–61)

In tiny embedded projects, programmers often write a **Super Loop**:

```c
while (1) {
    read_sensors();
    update_display();
    send_uart();
}
```

- **Pros**: Simple, zero OS overhead, very little RAM/Flash needed.
- **Cons (Why it breaks as systems grow)**:
  1. **No priorities**: If `update_display()` takes 50 ms, `read_sensors()` has to wait 50 ms even if it is urgent.
  2. **Poor timing**: As you add more functions to the loop, every function runs slower and less predictably.
  3. **One stuck task breaks everything**: If one function hangs, the whole device freezes.

*(You can add interrupts to a super loop for urgent events, but once you have 5–10 concurrent activities with different speeds and deadlines, managing them manually becomes messy — that is **why** we use an RTOS.)*

---

## 3. What is an RTOS? (Unit 4, Page 73–79)

An **RTOS (Real-Time Operating System)** is a lightweight operating system designed to run multiple tasks **while guaranteeing predictable timing**.

> **Key idea**: "Real-time" does **not** mean "super fast". It means **deterministic** — you know *in advance* how long the kernel takes and that the **highest-priority ready task will always run immediately**.

### GPOS vs. RTOS (Page 76–77)

| | GPOS (Windows, Desktop Linux) | RTOS (FreeRTOS, VxWorks, QNX, **ferrOS**) |
| --- | --- | --- |
| **Goal** | High overall throughput & fairness | **Deterministic response time** & deadlines |
| **Scheduling** | Tries to give everyone a fair turn | Always runs the **highest-priority ready task** |
| **Memory** | Virtual memory, paging, `malloc`/`free` | Static or fixed-block memory (no fragmentation) |
| **Footprint** | Gigabytes | Kilobytes |

### What Does the Real-Time Kernel Do? (Page 78–79)

The **kernel** is the core of the RTOS. Its 7 main jobs are:

1. **Task management**: Create/delete tasks, track each task in a **TCB (Task Control Block)**.
2. **Task scheduling**: Decide *which* task gets the CPU right now.
3. **Task synchronization**: Let tasks safely share data and wait for events (`Mutex`, `Semaphore`, `Queue`, `EventFlags`).
4. **Time management**: Track system ticks and wake sleeping/periodic tasks on time.
5. **Interrupt handling**: Let hardware events wake tasks quickly.
6. **Memory management**: Give tasks memory in predictable constant time (or static allocation).
7. **Error / Fault handling**: Catch timeouts, deadlocks, stack overflows, and CPU faults.

---

## 4. Where is an RTOS Used?

Use an RTOS **where a device must do several things at once with strict timing**:

- **Automotive**: ABS braking, engine fuel injection, airbag deployment.
- **Medical**: Pacemakers, infusion pumps, ECG monitors.
- **Robotics & Drones**: Balancing motors at 1 kHz while reading GPS and radio commands.
- **Industrial & Telecom**: PLCs, motor controllers, network routers/switches.
- **Consumer**: Smartwatches, flight controllers, digital cameras.

*(If a chip only blinks one LED or reads one button, a bare-metal super loop is simpler and cheaper — you don't need an RTOS there.)*

---

## 5. How Does an RTOS Work? (Step-by-Step)

### A. Tasks, Threads, and the TCB (Page 78–79, 85–90)

- A **task** (or **thread**) is just a function that has its **own stack** and **own saved CPU registers**, so it *feels* like it has the CPU to itself.
- Inside the kernel, every task is represented by a **TCB (Task Control Block)** storing:
  - Task ID & Priority
  - Current State (`Ready`, `Running`, `Blocked`, `Suspended`, `Terminated`)
  - Saved Stack Pointer (`SP`) — points to where its CPU registers were saved when it last paused.

### B. Task States (Page 87–88)

```
  [Created] ──► [Ready] ◄──── preempted / woken ────┐
                  │  ▲                              │
         picked   │  │ time slice / yield           │
                  ▼  │                              │
               [Running] ──► wait for sleep/lock ──► [Blocked]
                  │
                  └──► finished ──► [Terminated]
```

- **Ready**: Wants to run, waiting in the ready queue for a higher-priority task to finish or block.
- **Running**: Currently executing on the CPU (on a single-core MCU, only **one** task is Running at a time).
- **Blocked**: Waiting for time (`sleep`) or a resource (`Semaphore`, `Queue`, `Mutex`). Uses **0% CPU** while waiting!
- **Suspended**: Manually paused until `resume()` is called.

### C. How Context Switching Works (Page 91–92)

On a single CPU, tasks take turns **so fast** they appear to run simultaneously:

1. An interrupt (like the 1 ms `SysTick` timer) or a blocking call triggers a **context switch** (on ARM Cortex-M, via `PendSV`).
2. **Save**: Push the current task's CPU registers (`r4–r11`, while hardware already pushed `r0–r3, r12, lr, pc, xpsr`) onto **its** stack, and save its `SP` into its TCB.
3. **Pick next**: Scheduler picks the highest-priority `Ready` task.
4. **Restore**: Load the new task's `SP` from its TCB, pop its saved registers, and jump back to where *it* left off.

### D. How Scheduling Works (Page 93–105)

The PDF contrasts three styles of multitasking:

1. **Co-operative**: A task keeps the CPU until *it* voluntarily yields. One greedy/buggy task starves everyone else.
2. **Non-preemptive**: A task runs until it finishes or blocks for I/O, even if a higher-priority task becomes ready.
3. **Preemptive (used by RTOSes like ferrOS)**:
   - If a high-priority task becomes ready (e.g., woken by an interrupt), the kernel **immediately stops (preempts)** the lower-priority task and switches to the high-priority one.
   - Tasks with the **same priority** share the CPU using **Round-Robin** time slicing (each gets a fixed number of ticks, then rotates to the back).

**Good scheduler goals (Page 94–95)**:

- High CPU utilization, high throughput, and **minimum** waiting time, turnaround time, and **response time**.
- **Starvation & Aging (Page 102)**: If high-priority tasks never sleep, low-priority tasks never run (*starvation*). In general OSes, *aging* slowly boosts waiting tasks; in a hard RTOS, you design high-priority tasks to block/sleep when idle.

### E. Time & Memory Management (Page 80–83)

- **Timer Tick**: A hardware timer fires at a fixed rate (e.g., every **1 ms** = 1 kHz). Each tick increments the system tick counter, wakes tasks whose `sleep` deadline arrived, and checks round-robin time slices.
  - Note on 32-bit tick wraparound (Page 82–83): at 1 ms per tick, a 32-bit counter wraps after $2^{32} \text{ ms} \approx 49.7 \text{ days}$, so kernels must use wrap-safe comparisons.
- **Why no `malloc`? (Page 80–81)**: Standard dynamic allocation takes unpredictable time and causes **memory fragmentation**. An RTOS uses **static allocation** or **fixed-size memory blocks** so allocation time is constant and deterministic.

### F. Interrupts vs. Tasks (Page 81–82)

- **Synchronous interrupts** (faults, `SVC` system call): Caused directly by the running instruction.
- **Asynchronous interrupts** (UART RX, GPIO button, Timer): Happen at any random moment from external hardware.
- **Golden rule of ISRs**: An Interrupt Service Routine (ISR) interrupts *everything*, including high-priority tasks. So keep ISRs **tiny and non-blocking**: read the hardware register, call `*_from_isr()` to wake a task, and exit so the task does the heavy work.

### G. Task Communication & Synchronization

When tasks work together, they need safe ways to talk and share resources:

- **Queue (Message Passing)**: Task A puts data into a bounded FIFO buffer; Task B reads it. Safe, no shared-variable races.
- **Semaphore (Signaling / Counting)**: An ISR or task calls `give()` to signal "data is ready"; a waiting task calls `take()` to wake up.
- **Mutex (Mutual Exclusion + Priority Inheritance)**: Protects a shared resource (like SPI or a shared struct). Only the task that locked it can unlock it.
  - **Priority Inversion problem**: Low-priority task `L` holds a mutex; High-priority task `H` waits for it; Medium-priority task `M` preempts `L` and stalls `H` indefinitely!
  - **Priority Inheritance fix**: While `H` waits on `L`, the RTOS temporarily boosts `L`'s priority to `H`'s level so `M` cannot delay `L`, letting `L` finish and release the mutex quickly.
- **Event Flags**: Wait for *any* or *all* of 32 event bits to be set.

---

## 6. Quick Q&A Cheat Sheet

- **What is an RTOS?**
  A small OS that lets multiple tasks share one CPU while guaranteeing the **highest-priority ready task runs on time** (deterministic behavior).
- **Why use an RTOS instead of a super loop?**
  To separate independent jobs into clean tasks with priorities, sleep without wasting CPU, handle strict deadlines, and safely share data via queues/mutexes.
- **Where is it used?**
  Cars (ABS, airbags), medical devices, drones/robotics, industrial controllers, routers, wearables — anywhere timing matters.
- **How does it switch tasks?**
  Via a hardware exception (`PendSV` on Cortex-M) that saves the outgoing task's CPU registers onto its own stack, updates the stack pointer in the TCB, and restores the incoming task's registers.
- **Mutex vs. Semaphore?**
  A **Mutex** is for **locking/ownership** of a resource and supports **priority inheritance**. A **Semaphore** is for **signaling** (e.g., ISR waking a task) and has no owner.
