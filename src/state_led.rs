use esp_hal::time;
use smart_leds::{RGB8, brightness, colors, gamma};

pub struct LedPixelGenerator<const LED_NUM: usize> {
    brightness_level: u8,
    current_mode: LedMode,
    start_time: time::Instant,
    pixels: [RGB8; LED_NUM],
}

impl<const LED_NUM: usize> LedPixelGenerator<LED_NUM> {
    pub fn new(brightness_level: u8, pixels: [RGB8; LED_NUM]) -> Self {
        Self {
            brightness_level,
            current_mode: LedMode::Idle,
            start_time: time::Instant::now(),
            pixels,
        }
    }

    pub fn set_mode(&mut self, mode: LedMode) {
        if mode == self.current_mode {
            return;
        }
        
        self.current_mode = mode;
        self.start_time = time::Instant::now();
    }

    pub fn update_pixels(&mut self) {
        let animation = self.current_mode.into_animation();
        let led_num = self.pixels.len();
        let length_ms = animation.length_ms(led_num);
        let elapsed_ms = if length_ms == 0 {
            0
        } else {
            self.start_time.elapsed().as_millis() % length_ms as u64
        };

        for (i, pixel) in self.pixels.iter_mut().enumerate() {
            let value = animation.value(&LedAnimationContext {
                elapsed_ms: elapsed_ms as u32,
                led_index: i,
                led_num,
            });
            *pixel = value;
        }
    }

    pub fn get_pixels(&self) -> impl Iterator<Item = RGB8> {
        brightness(gamma(self.pixels.iter().cloned()), self.brightness_level)
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum LedMode {
    Idle,
    Scanning,
    Connecting,
    Connected,
    Error,
}

impl LedMode {
    pub fn into_animation(self) -> LedAnimationType {
        match self {
            LedMode::Idle => {
                LedAnimationType::Breathing(BreathingAnimation::new(colors::ORANGE, 2000))
            }
            LedMode::Scanning => LedAnimationType::Blink(BlinkAnimation::new(colors::BLUE, 500)),
            LedMode::Connecting => {
                LedAnimationType::Breathing(BreathingAnimation::new(colors::BLUE, 1000))
            }
            LedMode::Connected => {
                LedAnimationType::HueCycle(HueCycleAnimation::new(0, 255, 255, 40, 5))
            }
            LedMode::Error => {
                LedAnimationType::Breathing(BreathingAnimation::new(colors::RED, 2000))
            }
        }
    }
}

impl From<u8> for LedMode {
    fn from(value: u8) -> Self {
        unsafe { core::mem::transmute::<u8, Self>(value) }
    }
}

pub enum LedAnimationType {
    Breathing(BreathingAnimation),
    Blink(BlinkAnimation),
    HueCycle(HueCycleAnimation),
}

impl LedAnimation for LedAnimationType {
    fn length_ms(&self, led_num: usize) -> u32 {
        match self {
            LedAnimationType::Breathing(anim) => anim.length_ms(led_num),
            LedAnimationType::Blink(anim) => anim.length_ms(led_num),
            LedAnimationType::HueCycle(anim) => anim.length_ms(led_num),
        }
    }

    fn value(&self, ctx: &LedAnimationContext) -> RGB8 {
        match self {
            LedAnimationType::Breathing(anim) => anim.value(ctx),
            LedAnimationType::Blink(anim) => anim.value(ctx),
            LedAnimationType::HueCycle(anim) => anim.value(ctx),
        }
    }
}

pub struct LedAnimationContext {
    elapsed_ms: u32,
    led_index: usize,
    led_num: usize,
}

pub trait LedAnimation {
    fn length_ms(&self, led_num: usize) -> u32;
    fn value(&self, ctx: &LedAnimationContext) -> RGB8;
}

pub struct BreathingAnimation {
    color: RGB8,
    fade_duration_ms: u32,
}

impl BreathingAnimation {
    fn new(color: RGB8, fade_duration_ms: u32) -> Self {
        Self {
            color,
            fade_duration_ms,
        }
    }
}

impl LedAnimation for BreathingAnimation {
    fn length_ms(&self, _led_num: usize) -> u32 {
        self.fade_duration_ms * 2
    }

    fn value(&self, ctx: &LedAnimationContext) -> RGB8 {
        let progress = (ctx.elapsed_ms as f32 / self.length_ms(ctx.led_num) as f32).clamp(0.0, 1.0);

        // brightness 0% -> 100% -> 0%
        let brightness = if progress < 0.5 {
            progress * 2.0
        } else {
            1.0 - (progress - 0.5) * 2.0
        };

        RGB8 {
            r: ((self.color.r as f32) * brightness) as u8,
            g: ((self.color.g as f32) * brightness) as u8,
            b: ((self.color.b as f32) * brightness) as u8,
        }
    }
}

pub struct BlinkAnimation {
    color: RGB8,
    duration_ms: u32,
}

impl BlinkAnimation {
    fn new(color: RGB8, duration_ms: u32) -> Self {
        Self { color, duration_ms }
    }
}

impl LedAnimation for BlinkAnimation {
    fn length_ms(&self, _led_num: usize) -> u32 {
        self.duration_ms * 2
    }

    fn value(&self, ctx: &LedAnimationContext) -> RGB8 {
        if ctx.elapsed_ms < self.duration_ms {
            self.color
        } else {
            RGB8::default()
        }
    }
}

pub struct HueCycleAnimation {
    hue: u8,
    sat: u8,
    val: u8,
    hue_accum_per_sec: u16,
    hue_accum_per_index: u16,
    length_ms: u32,
}

impl HueCycleAnimation {
    pub fn new(hue: u8, sat: u8, val: u8, hue_deg_per_sec: i32, hue_deg_per_index: i32) -> Self {
        const fn deg_to_accum(deg: i32) -> u16 {
            // deg/s -> accum/s is `deg/s * 8192 / 45`
            let accum = (deg % 360) as i64 * 8192 / 45;
            accum.rem_euclid(u16::MAX as i64 + 1) as u16
        }

        let hue_accum_per_sec = deg_to_accum(hue_deg_per_sec as _);
        let hue_accum_per_index = deg_to_accum(hue_deg_per_index as _);

        Self {
            hue,
            sat,
            val,
            hue_accum_per_sec,
            hue_accum_per_index,
            length_ms: Self::period_ms_strict(hue_accum_per_sec),
        }
    }

    fn period_ms_strict(hue_accum_per_sec: u16) -> u32 {
        const M: u32 = u16::MAX as u32 + 1;
        let v = hue_accum_per_sec as u32;
        if v == 0 {
            return 0;
        }
        let g = gcd(M, v);
        1000 * (M / g)
    }
}

#[inline]
const fn gcd(mut a: u32, mut b: u32) -> u32 {
    while b != 0 {
        let r = a % b;
        a = b;
        b = r;
    }
    a
}

impl LedAnimation for HueCycleAnimation {
    fn length_ms(&self, _led_num: usize) -> u32 {
        self.length_ms
    }

    fn value(&self, ctx: &LedAnimationContext) -> RGB8 {
        // scale up to 0..255 -> 0..65535
        let hue_accum = (self.hue as u16) << 8;

        // we need to advance by elapsed_ms, so do `* elapsed_ms / 1000`
        let step = (self.hue_accum_per_sec as i64 * ctx.elapsed_ms as i64 / 1000)
            .wrapping_add(self.hue_accum_per_index as i64 * ctx.led_index as i64);

        let new_accum = (hue_accum as i64)
            .wrapping_add(step)
            .rem_euclid(u16::MAX as i64 + 1) as u16;
        let hue = (new_accum >> 8) as u8;

        smart_leds::hsv::hsv2rgb(smart_leds::hsv::Hsv {
            hue,
            sat: self.sat,
            val: self.val,
        })
    }
}
