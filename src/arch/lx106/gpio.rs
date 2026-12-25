//! On-board LED on GPIO2 (NodeMCU pin D4). The LED is on when the pin is low.

const IOMUX_GPIO2: *mut u32 = 0x6000_0838 as *mut u32;
const GPIO_OUT_SET: *mut u32 = 0x6000_0304 as *mut u32;
const GPIO_OUT_CLEAR: *mut u32 = 0x6000_0308 as *mut u32;
const GPIO_ENABLE_SET: *mut u32 = 0x6000_0310 as *mut u32;
const LED: u32 = 1 << 2;

pub fn led_init() {
    // SAFETY: ESP8266 pin mux and GPIO registers.
    unsafe {
        IOMUX_GPIO2.write_volatile(0); // function 0: GPIO2
        GPIO_OUT_SET.write_volatile(LED);
        GPIO_ENABLE_SET.write_volatile(LED);
    }
}

pub fn led_set(on: bool) {
    let reg = if on { GPIO_OUT_CLEAR } else { GPIO_OUT_SET };
    // SAFETY: Write-one-to-set/clear GPIO register.
    unsafe { reg.write_volatile(LED) };
}
