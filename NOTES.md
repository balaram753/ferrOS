# Embedded Systems & RTOS — Complete Notes From 0

> **Who is this for?** Complete beginners. Every concept is explained from scratch in plain English with everyday examples.
> **Source**: Summarized and simplified from *MRCET Embedded Systems Design (ESD) Digital Notes* (starting from **Page 5** through **Unit 5**).

---

## Part 0: The Big Picture (Start Here!)

Before any jargon, answer these 4 questions in 30 seconds:

1. **What is an Embedded System?**
   A tiny computer hidden **inside** a product (washing machine, car brakes, microwave, smartwatch) built to do **one specific job**.
2. **Why do we need an RTOS?**
   When a device only blinks 1 LED, a simple `while(1)` loop is enough. When it must do **5 things at once with strict timing** (read sensors, spin motors, talk over UART/Wi-Fi, check buttons), a `while(1)` loop gets messy and misses deadlines. An **RTOS (Real-Time Operating System)** lets each job be its own independent **task** and guarantees the most urgent task **always runs on time**.
3. **Where is an RTOS used?**
   Anywhere timing matters: car airbags & ABS brakes, pacemakers, drones/robots, factory machines, Wi-Fi routers, smartwatches.
4. **How does an RTOS work?**
   A hardware timer ticks every ~1 ms. On each tick (or when a task waits/wakes), the RTOS **saves** the current task's CPU registers onto its stack, **picks** the highest-priority ready task, and **restores** that task's registers so it continues right where it left off.

---

## Part 1: Embedded Systems Basics (Unit 1, Page 5–24)

### 1.1 Embedded System vs. Normal Computer (PC / Laptop)

| Feature | General-Purpose PC (Windows/Linux) | Embedded System |
|---|---|---|
| **Job** | Runs many changing apps (browser, games, Word) | Built for **one fixed job** |
| **OS** | Always has a big OS | Might have **no OS** (bare-metal) or a tiny **RTOS** |
| **Apps** | User installs/deletes apps | Firmware is fixed in Flash/ROM |
| **Goal** | High average speed | **Predictable timing**, low power, small size, low cost |
| **Memory** | Gigabytes of RAM & disk | Kilobytes of RAM & Flash |

### 1.2 How Embedded Systems Are Classified (Page 6–8)
1. **By Generation**:
   - *1st Gen*: 8-bit chips (8085, Z80), simple assembly code (digital watches, calculators).
   - *2nd Gen*: 16-bit chips (8086, 68000), early embedded OSes.
   - *3rd Gen*: 32-bit processors, DSPs, ARM Cortex-M, RTOSes (modern cars, routers).
   - *4th Gen*: System-on-Chip (SoC), multi-core, wireless + AI at the edge.
2. **By Complexity**:
   - *Small-scale*: Simple 8/16-bit MCU, no OS or tiny loop (toy, toaster).
   - *Medium-scale*: 16/32-bit MCU with an RTOS (printer, router, drone).
   - *Large-scale*: Multi-core 32/64-bit SoC with Embedded Linux/RTOS (car infotainment, medical imaging).
3. **By Timing (Deterministic Behavior)**:
   - **Hard Real-Time**: Missing a deadline = disaster (*"A late answer is a wrong answer"* — airbag, ABS, pacemaker).
   - **Soft Real-Time**: Missing a deadline is annoying, not fatal (audio/video player stutter, ATM taking 1 extra second).
4. **By Triggering**:
   - **Event-triggered**: Reacts when an event happens (button press, packet arrives).
   - **Time-triggered**: Runs on a strict clock schedule (sample sensor every 10 ms).

### 1.3 Why Do We Build Embedded Systems? (6 Main Purposes, Page 9–12)
1. **Data Collection / Storage / Representation**: Thermometer, digital camera, ECG logger.
2. **Data Communication**: Wi-Fi router, Bluetooth headset, network switch.
3. **Data (Signal) Processing**: Hearing aid, noise-canceling headphones, radar.
4. **Monitoring**: Heart-rate monitor, smoke detector (watches values, raises alarm, doesn't control).
5. **Control**: Air conditioner, cruise control (reads **sensor** → compares with target → drives **actuator**).
6. **Application-Specific UI**: Washing machine panel, ATM screen, microwave keypad.

---

## Part 2: Hardware Inside an Embedded System (Unit 2, Page 25–55)

### 2.1 Microprocessor vs. Microcontroller (Page 25–26)
- **Microprocessor (MPU)** = **Just the brain (CPU)** on a chip (ALU + Control Unit + Registers). To work, you must wire external RAM, Flash, Timers, and I/O chips around it. Used in PCs and high-end systems.
- **Microcontroller (MCU)** = **Whole mini-computer on one chip**: CPU + RAM + Flash/ROM + Timers + Interrupt Controller + UART/SPI/I2C + GPIO pins all inside one silicon chip! Cheap, low-power, self-contained (e.g., ARM Cortex-M3, STM32, AVR, 8051).

### 2.2 Other Core Chips (Page 27–35)
- **GPP (General-Purpose Processor)**: Built for general computing (x86).
- **ASIP (Application-Specific Instruction Set Processor)**: Processor tuned for a domain (network, automotive).
- **DSP (Digital Signal Processor)**: Special chip built to do fast math (`multiply-accumulate`) on audio, video, and radio signals (2–3x faster than a GPP at signal math).
- **ASIC (Application-Specific IC)**: Custom silicon chip designed for one company/product. Tiny and fast, but huge upfront design cost (NRE). (*ASSP* is an ASIC sold openly to many customers.)
- **PLD (Programmable Logic Device — CPLD / FPGA)**: Reprogrammable hardware logic! Instead of writing software instructions, you configure logic gates after manufacturing. Great for prototyping and custom high-speed interfaces.
- **COTS (Commercial Off-The-Shelf)**: Ready-made standard chips/modules bought "as-is" to save time.

### 2.3 CPU Architecture Basics (Page 28–31)
- **RISC vs. CISC**:
  - **RISC** (ARM Cortex-M): Few, simple, fixed-length instructions; easy to pipeline; operations happen only on registers (`load`/`store` for memory); lots of registers.
  - **CISC** (x86): Many complex, variable-length instructions; instructions can touch memory directly.
- **Harvard vs. Von Neumann**:
  - **Von Neumann**: One shared bus for instructions AND data (simpler/cheaper, but CPU can't fetch an instruction and read data at the exact same instant).
  - **Harvard**: Separate buses for instructions and data (CPU can fetch the next instruction while reading/writing data → faster pipelining, harder to corrupt code).
- **Endianness (Byte Order in Memory)**:
  - **Little-endian** (ARM Cortex-M, x86): *Little end first* — lowest byte stored at the lowest address.
  - **Big-endian**: *Big end first* — highest byte stored at the lowest address.
- **Instruction Pipelining**: Overlapping **Fetch → Decode → Execute** for consecutive instructions, like an assembly line, so one instruction finishes nearly every clock cycle.

### 2.4 Memory: ROM vs. RAM (Page 45)
- **ROM / Flash (Non-volatile — keeps data when power is off)**: Stores your program code and constants.
  - **NOR Flash**: Supports **XIP (Execute-In-Place)** — CPU runs code directly from Flash without copying it to RAM (used in MCUs).
  - **NAND Flash**: Denser & cheaper, used for bulk storage (SD cards, eMMC), doesn't support XIP.
  - **EEPROM**: Byte-erasable non-volatile memory for small settings/calibration data.
- **RAM (Volatile — loses data when power is off)**: Stores variables, stack, and runtime data.
  - **SRAM**: Fast, doesn't need refreshing, used inside MCUs (kilobytes).
  - **DRAM**: Cheaper & larger (megabytes/gigabytes), needs constant refreshing, used in PCs/SoCs.

### 2.5 Sensors, Actuators & Common I/O Devices (Page 46–52)
- **Sensor (Input)**: Converts physical world → electrical signal (Temperature, IR, Ultrasonic, PIR motion, Hall-effect, Smoke).
- **Actuator (Output)**: Converts electrical signal → physical action (Motor, Relay, Speaker).
- **Common I/O**:
  - **LED**: Visual status indicator (needs a series resistor to limit current).
  - **7-Segment Display**: 7 LEDs (A–G) + decimal point (DP) to show digits; *Common Anode* or *Common Cathode*.
  - **Optocoupler**: LED + phototransistor inside one package — passes signals using light to **electrically isolate** high voltage from your MCU.
  - **Stepper Motor**: Moves in exact discrete steps (used in printers, 3D printers, CNC). *Unipolar* (easy control) vs. *Bipolar* (stronger, needs H-bridge).
  - **Relay**: Electromagnet-controlled mechanical switch that lets a tiny 3.3V MCU pin switch high-power AC/DC loads.
  - **Piezo Buzzer**: Makes beeps/tones (*Self-driving* = fixed tone; *External-driving* = variable frequency).
  - **Push Button**: Momentary input switch (*Push-to-Make* = normally open; *Push-to-Break* = normally closed).

---

## Part 3: Embedded Firmware Design (Unit 3, Page 56–72)

**Firmware** is the software permanently flashed into the embedded system's ROM/Flash.

### Approach 1: The Super Loop (`while(1)`)
```c
int main(void) {
    init_hardware();
    while (1) {
        read_sensors();
        process_data();
        update_display();
    }
}
```
- **Good for**: Tiny systems with 1–3 simple jobs and no strict timing.
- **Breaks when**: One slow function (`update_display()` taking 50 ms) blocks an urgent function (`read_sensors()` needing 1 ms response), or when one bug hangs the entire system.

### Approach 2: Embedded OS / RTOS-Based Design
Split the firmware into **independent tasks** (`sensor_task`, `motor_task`, `ui_task`), give each a **priority**, and let the **RTOS kernel** schedule them!

### How Code Becomes Firmware
Source code (C or Rust) → **Compiler** (turns code into CPU instructions) → **Linker** (places `.text` code in Flash and `.data`/`.bss` variables in RAM using a linker script like `link.ld`) → **ELF / BIN / HEX** file flashed onto the chip.

---

## Part 4: RTOS From Zero (Unit 4, Page 73–115)

### 4.1 What is an Operating System & Kernel? (Page 73–76)
An **OS** sits between your application code and the raw hardware so you don't have to manage CPU sharing, timers, and locks by hand.
- **Kernel**: The core engine of the OS.
- **Kernel Space vs. User Space**:
  - *Kernel space*: Protected memory where the OS core lives.
  - *User space*: Memory where apps run. *(Note: On small Cortex-M RTOSes without an MMU, everything often runs together in privileged mode for speed.)*
- **Monolithic Kernel** (Linux): All OS services (drivers, filesystem, scheduler) run inside kernel space. Fast, but one driver bug can crash the whole OS.
- **Microkernel** (QNX, Minix): Only essentials (scheduler, IPC, basic memory/timers) are in the kernel; drivers/filesystems run as separate user-space "servers". Very reliable and modular.

### 4.2 GPOS vs. RTOS (Page 76–77)
- **GPOS (General-Purpose OS)** — Windows, macOS, Desktop Linux:
  - Tries to be fair to all apps and maximize average speed.
  - Can pause randomly (paging, background updates) → **not deterministic**.
- **RTOS (Real-Time OS)** — FreeRTOS, Zephyr, VxWorks, QNX, **ferrOS**:
  - **Deterministic**: Every kernel operation has a known, bounded time.
  - **Priority-driven**: Always runs the **highest-priority ready task** immediately.

### 4.3 Hard vs. Soft Real-Time (Page 84–85)
- **Hard Real-Time**: Missing a deadline = catastrophic failure (*"A late answer is a wrong answer"*). No virtual memory, usually automatic (no human-in-the-loop). Example: Airbag, ABS, pacemaker.
- **Soft Real-Time**: Missing a deadline reduces quality, not safety (*"A late answer is acceptable, just slower"*). Often has human interaction. Example: ATM, video player.

### 4.4 Tasks, Processes, Threads & the TCB (Page 78–79, 85–90)
- **Process**: A program in execution with its **own private memory** (Code, Data, Stack) and resources. Heavy to create and switch.
- **Thread (or Task in an RTOS)**: A single flow of execution **inside** a process/program. All tasks share the same global code & data memory, **but each task gets its own Stack and CPU registers**. Very fast and cheap to switch!
- **TCB (Task Control Block)**: The kernel's "ID card" struct for each task. Stores:
  - Task ID, State, Priority
  - Saved Stack Pointer (`SP`)
  - Links to ready/wait/delay lists and stack bounds.

### 4.5 Task States (Life Cycle, Page 87–88)
```
  [Created/Dormant] ──► [Ready] ◄──── preempted / woken ────┐
                          │  ▲                              │
                 picked   │  │ time slice / yield           │
                          ▼  │                              │
                      [Running] ──► wait (sleep/sem/mtx) ─► [Blocked]
                          │
                          ├──► suspend() ──► [Suspended]
                          └──► exit()    ──► [Terminated]
```
- **Ready**: Waiting in the ready queue for its turn on the CPU.
- **Running**: Currently executing on the CPU (only 1 task at a time on 1 core).
- **Blocked**: Waiting for time (`sleep`) or an event/lock (`Semaphore`, `Queue`, `Mutex`). Uses **0% CPU**.
- **Suspended**: Paused manually until `resume()` is called.
- **Idle Task**: A built-in lowest-priority task (priority 31 in ferrOS) that runs `WFI` (Wait For Interrupt) when no other task wants to run.

### 4.6 Context Switching: How 1 CPU Runs Many Tasks (Page 91–92)
Think of a chef cooking 3 dishes by switching between them: before leaving Dish A, write down what step you're on; when returning, read your note and continue.
1. Triggered by `SysTick` (timer), `PendSV` (software interrupt), or a task blocking/yielding.
2. **Save**: Push current task's CPU registers (`r4–r11`, while hardware pushes `r0–r3, r12, lr, pc, xpsr`) onto **its** stack, and save its `SP` into its TCB.
3. **Select**: Scheduler picks the highest-priority `Ready` task.
4. **Restore**: Load the new task's `SP` from its TCB, pop its registers, and resume where it paused.

### 4.7 Scheduling Algorithms (Page 93–105)
**Goal of a good scheduler**: High CPU utilization, high throughput, **low** turnaround time, **low** waiting time, **low** response time.

**Three Multitasking Models**:
1. **Co-operative**: Task keeps CPU until it voluntarily yields (`yield()`). One stuck task freezes everything.
2. **Non-preemptive**: Task keeps CPU until it finishes or blocks (`Blocked`), even if a higher-priority task wakes up.
   - *FCFS / FIFO*: First in ready queue runs first (simple, but slow CPU-heavy tasks stall fast I/O tasks).
   - *LCFS / LIFO*: Last in runs first.
   - *SJF (Shortest Job First)*: Shortest task runs first (minimal average wait, but long tasks can starve).
   - *Non-preemptive Priority*: Highest priority runs until done/blocked.
3. **Preemptive (Standard for RTOS)**: Kernel can **interrupt and pause** a running task immediately when a higher-priority task becomes ready!
   - *Preemptive Priority*: Highest-priority ready task always owns the CPU (used by **ferrOS** and FreeRTOS).
   - *Round-Robin (RR)*: Tasks with the **same priority** share the CPU in equal fixed **time slices** (e.g., 10 ms each, rotating to the back of the queue).
   - *SRT (Shortest Remaining Time)*: Preemptive version of SJF.
- **Starvation & Aging**: If high-priority tasks never sleep, low-priority tasks never run (*starvation*). *Aging* gradually raises waiting tasks' priority; in real-time systems, high-priority tasks are designed to block/sleep when idle.

### 4.8 Memory & Time Management in an RTOS (Page 80–83)
- **Why no `malloc`/`free` or Virtual Memory?**
  `malloc` causes **fragmentation** and takes unpredictable time; virtual memory swaps pages from disk, destroying determinism. RTOSes use **static allocation** or **fixed-size memory blocks** (constant $O(1)$ time).
- **Timer Tick**:
  A hardware timer (`SysTick`) interrupts at a fixed rate (e.g., **1 ms = 1000 Hz**). On each tick, the kernel:
  1. Increments the system tick counter (note: a 32-bit `1 ms` counter wraps every $2^{32}\text{ ms} \approx 49.7\text{ days}$, so kernels must use wrap-safe math).
  2. Wakes any sleeping/timed-out tasks whose deadline arrived.
  3. Decrements the current task's Round-Robin time slice and triggers a switch if expired or a higher-priority task woke up.

### 4.9 Interrupts & Device Drivers (Page 81–82, 113–115)
- **Synchronous Interrupts**: Caused by the running instruction itself (divide-by-zero, MPU fault, `SVC` call).
- **Asynchronous Interrupts**: External hardware events (UART byte arrived, timer expired, button pressed) happening at any moment.
- **Nested Interrupts**: A higher-priority hardware interrupt can preempt a lower-priority ISR.
- **ISR vs. IST (Interrupt Service Thread)**: Keep the **ISR** tiny and fast (read register, call `give_from_isr()` / `send_from_isr()`, exit), and let a normal RTOS task (**IST**) do the slow processing. **Never block/sleep inside an ISR!**
- **Device Driver**: Software layer bridging the OS kernel and raw hardware registers.

### 4.10 Task Synchronization & Communication
When multiple tasks share hardware or data, you need safe tools:
- **Queue (Message Passing)**: Bounded FIFO buffer (`Queue<T, N>`). Producer calls `send()`, consumer calls `recv()`. No shared-variable corruption.
- **Semaphore**: A counter for **signaling** or **resource counting**.
  - Task/ISR calls `give()` (adds 1); waiting task calls `take()` (waits until > 0, subtracts 1). Has **no owner**.
- **Mutex (Mutual Exclusion)**: A lock with **ownership** protecting shared data/hardware. Only the task that `lock()`ed it can `unlock()` it (via RAII guard in Rust).
  - **Priority Inversion**: Low-priority `L` holds mutex; High-priority `H` blocks waiting for it; Medium-priority `M` preempts `L` and delays `H` forever!
  - **Priority Inheritance (PI)**: While `H` waits on `L`, the RTOS temporarily boosts `L` to `H`'s priority so `M` cannot preempt `L`. Once `L` unlocks, `L` drops back and `H` runs immediately.
- **Event Flags**: A 32-bit bitmask where tasks can wait for **ANY** or **ALL** selected bits to be set.
- **Deadlock**: Task A holds Lock 1 and waits for Lock 2; Task B holds Lock 2 and waits for Lock 1 — both stuck forever! Fix: always lock mutexes in a consistent global order (or use timeouts).

### 4.11 How to Choose an RTOS (Page 110–112)
- **Functional**: CPU architecture support, RAM/Flash footprint, deterministic scheduling, low interrupt latency, IPC primitives, modularity, networking/driver support, language support.
- **Non-Functional**: Open-source vs commercial cost, debugging tools, ease of use, vendor support.

---

## Part 5: Communication Interfaces (Unit 5, Page 116–139)

Embedded systems talk at two levels: **Onboard** (chip-to-chip on the same PCB) and **External** (product-to-outside-world).

### 5.1 Onboard Interfaces (Chip-to-Chip, Page 118–126)

| Interface | Wires | Speed | Sync / Async | Duplex | Key Fact |
|---|---|---|---|---|---|
| **I2C** | 2 (`SDA`, `SCL`) | 100 kbps – 3.4 Mbps | Synchronous | Half-duplex | Uses **7/10-bit addresses**; supports many masters & slaves on 2 wires |
| **SPI** | 4 (`MOSI`, `MISO`, `SCLK`, `CS`) | Fast (MHz+) | Synchronous | Full-duplex | Uses **Chip Select (`CS`)** per slave; fastest common sensor/display bus |
| **UART** | 2 (`TX`, `RX`) | 9600 – few Mbps | Asynchronous | Full-duplex | No clock wire — both sides must agree on **baud rate** (used for serial console/debug) |
| **1-Wire** | 1 data + GND | ~16 kbps | Asynchronous | Half-duplex | Power + data over one wire (e.g., DS18B20 temp sensor) |
| **Parallel** | 8/16/32 data + ctrl | Very fast | Sync/Async | Half/Full | Uses many pins; for high-speed memory/LCDs |

### 5.2 External Interfaces (Product-to-World, Page 117, 127–139)
- **Wired**:
  - **RS-232**: Classic serial port (long cables, ±12V levels).
  - **RS-485**: Differential twisted-pair, noise-immune, multi-drop up to ~1.2 km (industrial/Modbus).
  - **USB**: Plug-and-play host/device protocol (up to 480 Mbps+); host polls devices.
  - **Ethernet (TCP/IP)**: High-speed wired LAN networking.
- **Wireless**:
  - **Infrared (IR)**: Short-range line-of-sight (TV remotes).
  - **Bluetooth (BT / BLE)**: Short-range (~10 m) low-power personal devices.
  - **Wi-Fi**: High-speed wireless LAN (TCP/IP internet connectivity).
  - **ZigBee**: Very low-power mesh networking (smart home sensors).
  - **GPRS / Cellular**: Long-range mobile data anywhere there is cell coverage.

---

## Quick Revision Cheat Sheet

- **What is an RTOS?** A small, deterministic OS that runs multiple tasks on one CPU and guarantees the **highest-priority ready task runs immediately**.
- **Why use an RTOS?** Clean separation of tasks, no CPU wasted in busy-waits (`sleep` blocks cleanly), strict deadlines, and safe IPC (`Queue`, `Mutex`, `Semaphore`).
- **Where is it used?** Cars (ABS, airbags), medical devices, drones, industrial controllers, IoT devices.
- **How does it work?** `SysTick` (1 ms) + `PendSV` (save/restore registers on each task's stack) + priority scheduler (`CLZ` bitmap) + static memory + sync primitives.
- **Mutex vs. Semaphore?** **Mutex** = ownership + priority inheritance (for protecting shared resources). **Semaphore** = counter/signal with no owner (for ISR-to-task wakeups).
