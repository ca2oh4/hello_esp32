use esp_idf_svc::{
    hal::{
        gpio::{AnyIOPin, Gpio0, Input, PinDriver},
        i2s::{config, I2sDriver, I2S0, I2S1},
    },
    io::Read,
};
use std::sync::mpsc;
use std::thread;

const SAMPLE_RATE: u32 = 32000;

static WAV_DATA: &[u8] = include_bytes!("../assets/hello.wav");

static PCM_GAIN: u8 = 30;

fn amplify_pcm_data(input: &mut [u8], gain: u8) {
    // 每次处理 2 个字节（1 个 i16 样本）的可变切片
    for chunk in input.chunks_exact_mut(2) {
        // 将 u8 转换为 i16（小端模式）
        let sample = i16::from_le_bytes([chunk[0], chunk[1]]);
        // 应用增益
        let amplified = sample as i32 * gain as i32;
        // 钳位处理（防止溢出 i16 范围）
        let clamped = amplified.clamp(i16::MIN as i32, i16::MAX as i32) as i16;
        // 将处理后的样本写回原数组
        let bytes = clamped.to_le_bytes();
        chunk[0] = bytes[0];
        chunk[1] = bytes[1];
    }
}

fn player_task(
    i2s1: I2S1,
    bclk: AnyIOPin,
    dout: AnyIOPin,
    lrclk: AnyIOPin,
    mclk: Option<AnyIOPin>,
    rx: mpsc::Receiver<Vec<u8>>,
) {
    let i2s_config = config::StdConfig::new(
        config::Config::default().auto_clear(true),
        config::StdClkConfig::from_sample_rate_hz(SAMPLE_RATE),
        config::StdSlotConfig::philips_slot_default(
            config::DataBitWidth::Bits16,
            config::SlotMode::Mono,
        ),
        config::StdGpioConfig::default(),
    );

    let mut tx_driver = I2sDriver::new_std_tx(i2s1, &i2s_config, bclk, dout, mclk, lrclk).unwrap();

    tx_driver.tx_enable().unwrap();

    {
        // play the WAV file
        let mut data = WAV_DATA.to_vec();
        amplify_pcm_data(&mut data, PCM_GAIN);
        tx_driver.write_all(&data, 1000).unwrap();

        drop(data);
    }

    log_heap();

    // play the received data
    loop {
        let mut data = rx.recv().unwrap();
        amplify_pcm_data(&mut data, PCM_GAIN);
        tx_driver.write_all(&data, 1000).unwrap();

        drop(data);

        log_heap();
    }
}

fn record_task(
    mut button: PinDriver<'_, Gpio0, Input>,
    i2s: I2S0,
    ws: AnyIOPin,
    sck: AnyIOPin,
    din: AnyIOPin,
    mclk: Option<AnyIOPin>,
    tx: mpsc::SyncSender<Vec<u8>>,
) {
    let i2s_config = config::StdConfig::new(
        config::Config::default().auto_clear(true),
        config::StdClkConfig::from_sample_rate_hz(SAMPLE_RATE),
        config::StdSlotConfig::philips_slot_default(
            config::DataBitWidth::Bits16,
            config::SlotMode::Mono,
        ),
        config::StdGpioConfig::default(),
    );

    let mut rx_driver = I2sDriver::new_std_rx(i2s, &i2s_config, sck, din, mclk, ws).unwrap();

    loop {
        log::info!("Waiting for button press...");
        esp_idf_svc::hal::task::block_on(button.wait_for_rising_edge()).unwrap();
        log::info!("Button pressed, starting recording...");

        rx_driver.rx_enable().unwrap();
        let mut buffer = vec![0u8; 1 * SAMPLE_RATE as usize * 2]; // 1 seconds of audio at 16kHz, 16-bit mono
        rx_driver.read_exact(&mut buffer).unwrap();
        rx_driver.rx_disable().unwrap();

        log::info!("Recording complete, length: {} bytes", buffer.len());

        tx.send(buffer).unwrap();
    }
}

pub fn log_heap() {
    unsafe {
        use esp_idf_svc::sys::{heap_caps_get_free_size, MALLOC_CAP_INTERNAL, MALLOC_CAP_SPIRAM};

        log::info!(
            "Free SPIRAM heap size: {}",
            heap_caps_get_free_size(MALLOC_CAP_SPIRAM)
        );
        log::info!(
            "Free INTERNAL heap size: {}",
            heap_caps_get_free_size(MALLOC_CAP_INTERNAL)
        );
    }
}

fn main() {
    // It is necessary to call this function once. Otherwise some patches to the runtime
    // implemented by esp-idf-sys might not link properly. See https://github.com/esp-rs/esp-idf-template/issues/71
    esp_idf_svc::sys::link_patches();

    // Bind the log crate to the ESP Logging facilities
    esp_idf_svc::log::EspLogger::initialize_default();

    let peripherals = esp_idf_svc::hal::prelude::Peripherals::take().unwrap();

    log::info!("Hello, world!");

    let sck = peripherals.pins.gpio5;
    let din = peripherals.pins.gpio6;
    let ws = peripherals.pins.gpio4;

    let dout = peripherals.pins.gpio7;
    let bclk = peripherals.pins.gpio15;
    let lrclk = peripherals.pins.gpio16;

    let mut button = esp_idf_svc::hal::gpio::PinDriver::input(peripherals.pins.gpio0).unwrap();
    button.set_pull(esp_idf_svc::hal::gpio::Pull::Up).unwrap();
    button
        .set_interrupt_type(esp_idf_svc::hal::gpio::InterruptType::PosEdge)
        .unwrap();

    let (tx, rx) = mpsc::sync_channel(1);

    thread::spawn(|| {
        player_task(
            peripherals.i2s1,
            bclk.into(),
            dout.into(),
            lrclk.into(),
            None,
            rx,
        )
    });

    record_task(
        button,
        peripherals.i2s0,
        ws.into(),
        sck.into(),
        din.into(),
        None,
        tx,
    );
}
