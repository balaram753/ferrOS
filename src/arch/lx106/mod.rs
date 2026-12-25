//! Xtensa LX106 port (ESP8266 / NodeMCU).
//!
//! Everything runs from RAM: the boot ROM copies code into IRAM and data into
//! DRAM, so no Espressif SDK code is needed. There is no Wi-Fi support.
//!
//! Differences from the Cortex-M3 port:
//! - The LX106 has one usable interrupt level, so interrupts never nest.
//! - The context switch is requested with software interrupt 7 and performed on
//!   the way out of the interrupt handler, which gives PendSV-like behaviour.
//! - There is no MPU. A stack overflow is only found by the canary and SP check
//!   at the next context switch.

pub mod boot;
pub mod context;
pub mod gpio;
pub mod uart;
