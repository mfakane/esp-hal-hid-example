#![no_std]
#![no_main]

use core::{
    cell::RefCell,
    sync::atomic::{AtomicU8, Ordering},
};
use critical_section::Mutex;
use esp_backtrace as _;
use esp_hal::{
    delay, gpio, handler, init, interrupt, otg_fs as usb, peripherals, rmt, system, time,
};
use esp_hal_smartled::{SmartLedsAdapter, smart_led_buffer};
use smart_leds::{RGB8, SmartLedsWrite};
use usb_device::{bus, device};
use usbd_hid::{UsbError, descriptor, hid_class};

mod state_led;

esp_bootloader_esp_idf::esp_app_desc!();

static mut EP_MEMORY: [u32; 1024] = [0; 1024];
static mut USB_ALLOCATOR: core::cell::OnceCell<
    bus::UsbBusAllocator<usb::UsbBus<usb::Usb<'static>>>,
> = core::cell::OnceCell::new();
static USB_DEVICE: Mutex<RefCell<Option<device::UsbDevice<usb::UsbBus<usb::Usb<'static>>>>>> =
    Mutex::new(RefCell::new(None));
static USB_HID: Mutex<RefCell<Option<hid_class::HIDClass<usb::UsbBus<usb::Usb<'static>>>>>> =
    Mutex::new(RefCell::new(None));
static BUTTON: Mutex<RefCell<Option<gpio::Input>>> = Mutex::new(RefCell::new(None));
static LED_MODE: AtomicU8 = AtomicU8::new(state_led::LedMode::Idle as u8);

#[esp_hal::main]
fn main() -> ! {
    esp_println::logger::init_logger_from_env();
    esp_alloc::heap_allocator!(size: 72 * 1024);

    app_main().unwrap();

    panic!("Main loop exited unexpectedly");
}

fn app_main() -> anyhow::Result<()> {
    let config = esp_hal::Config::default();
    let peripherals = init(config);

    let usb_port = usb::Usb::new(peripherals.USB0, peripherals.GPIO20, peripherals.GPIO19);

    #[allow(static_mut_refs)]
    let usb_allocator = unsafe {
        USB_ALLOCATOR
            .set(usb::UsbBus::new(usb_port, &mut EP_MEMORY))
            .map_err(|_| {
                anyhow::anyhow!("Failed to set USB allocator - it may have already been set")
            })?;
        USB_ALLOCATOR.get().unwrap()
    };

    const USB_CLASS_HID: u8 = 0x03;
    critical_section::with(|cs| -> anyhow::Result<()> {
        USB_HID.borrow_ref_mut(cs).replace(hid_class::HIDClass::new(
            &usb_allocator,
            <descriptor::KeyboardReport as descriptor::SerializedDescriptor>::desc(),
            10,
        ));
        USB_DEVICE.borrow_ref_mut(cs).replace(
            // VID/PID for testing only (see https://pid.codes/1209/0001/)
            device::UsbDeviceBuilder::new(&usb_allocator, device::UsbVidPid(0x1209, 0x0001))
                .strings(&[device::StringDescriptors::default()
                    .manufacturer("NekoWorks")
                    .product("ESP32-S3 Boot Keyboard")])
                .map_err(|e| anyhow::anyhow!("Failed to set USB strings: {:?}", e))?
                .device_class(USB_CLASS_HID)
                .device_sub_class(hid_class::HidSubClass::Boot as _)
                .device_protocol(hid_class::HidProtocol::Keyboard as _)
                .build(),
        );
        Ok(())
    })?;

    unsafe {
        interrupt::bind_interrupt(peripherals::Interrupt::USB, interrupt_usb);
        interrupt::enable(peripherals::Interrupt::USB, interrupt::Priority::Priority1)
            .expect("Failed to enable USB interrupt");
    };

    let mut io = gpio::Io::new(peripherals.IO_MUX);
    io.set_interrupt_handler(interrupt_button);

    let mut button = gpio::Input::new(
        peripherals.GPIO41,
        gpio::InputConfig::default().with_pull(gpio::Pull::Up),
    );
    critical_section::with(|cs| {
        button.listen(gpio::Event::FallingEdge);
        BUTTON.borrow_ref_mut(cs).replace(button);
    });

    let delay = delay::Delay::new();
    let rmt_freq = time::Rate::from_mhz(80);
    let rmt = rmt::Rmt::new(peripherals.RMT, rmt_freq)
        .map_err(|e| anyhow::anyhow!("Failed to initialize RMT: {:?}", e))?;

    const LED_NUM: usize = 1;
    let mut led_driver =
        SmartLedsAdapter::new(rmt.channel0, peripherals.GPIO35, smart_led_buffer!(LED_NUM));
    let mut led_pix = state_led::LedPixelGenerator::new(32, [RGB8::default(); LED_NUM]);

    const LED_TICK_MS: u8 = 100;

    loop {
        led_pix.set_mode(get_led_mode());
        led_pix.update_pixels();
        led_driver
            .write(led_pix.get_pixels())
            .map_err(|e| anyhow::anyhow!("Failed to write to WS2812: {:?}", e))?;

        delay.delay_millis(LED_TICK_MS as _);
    }
}

fn get_led_mode() -> state_led::LedMode {
    LED_MODE.load(Ordering::Acquire).into()
}

fn set_led_mode(mode: state_led::LedMode) {
    LED_MODE.store(mode as u8, Ordering::Release);
}

extern "C" fn interrupt_usb() {
    critical_section::with(|cs| {
        if let (Some(usb_dev), Some(usb_hid)) = (
            USB_DEVICE.borrow_ref_mut(cs).as_mut(),
            USB_HID.borrow_ref_mut(cs).as_mut(),
        ) {
            usb_dev.poll(&mut [usb_hid]);
        }
    });
}

#[handler]
fn interrupt_button() {
    let current_mode = get_led_mode() as u8;
    let new_mode = (current_mode + 1) % 5;
    set_led_mode(new_mode.into());

    let _ = critical_section::with(|cs| -> anyhow::Result<(), UsbError> {
        if let Some(button) = BUTTON.borrow_ref_mut(cs).as_mut()
            && button.is_interrupt_set()
        {
            button.clear_interrupt();

            if let Some(usb_hid) = USB_HID.borrow_ref_mut(cs).as_ref() {
                interrupt::disable(system::Cpu::current(), peripherals::Interrupt::USB);

                // press B
                usb_hid.push_input(&usbd_hid::descriptor::KeyboardReport {
                    modifier: 0,
                    reserved: 0,
                    leds: 0,
                    keycodes: [
                        usbd_hid::descriptor::KeyboardUsage::KeyboardBb as _,
                        0,
                        0,
                        0,
                        0,
                        0,
                    ],
                })?;

                let delay = delay::Delay::new();
                delay.delay_millis(100);

                // release keys
                usb_hid.push_input(&usbd_hid::descriptor::KeyboardReport {
                    modifier: 0,
                    reserved: 0,
                    leds: 0,
                    keycodes: [0, 0, 0, 0, 0, 0],
                })?;

                interrupt::enable(peripherals::Interrupt::USB, interrupt::Priority::Priority1)
                    .expect("Failed to enable USB interrupt");
            }
        }

        Ok(())
    });
}
