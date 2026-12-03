//! The lights a guest lit on QEMU's USB keyboard, as QEMU reports them to a VNC client: the one
//! place QEMU shows them. It is what the device was told, and no lamp.
//!
//! Name: provisional, minted 2026-12-03 (UTC) by milestone/1213-usb-keyboard-lamps-and-repeat.

use std::io::{Error, Read, Result, Write};
use std::os::unix::net::UnixStream;
use std::time::Duration;

/// The LED state pseudo-encoding, -261, whose rectangles carry the keyboard's lights and no pixels.
const LED_STATE_ENCODING: i32 = -261;

/// The Caps Lock bit of an LED state.
const CAPITALS_LOCK_LIT: u8 = 1 << 2;

/// **One VNC connection that asked for nothing but the keyboard's lights.**
///
/// Name: provisional, minted 2026-12-03 (UTC) by milestone/1213-usb-keyboard-lamps-and-repeat.
pub(super) struct KeyboardLightsWatch {
    stream: UnixStream,
}

impl KeyboardLightsWatch {
    /// Connect to the VNC server at `sock` and ask it for the lights (RFC 6143 section 7).
    pub(super) fn connect(sock: &str) -> Result<Self> {
        let stream = UnixStream::connect(sock)?;
        stream.set_read_timeout(Some(Duration::from_secs(10)))?;
        stream.set_write_timeout(Some(Duration::from_secs(10)))?;
        let mut watch = Self { stream };
        let version: [u8; 12] = watch.read()?;
        if version != *b"RFB 003.008\n" {
            return Err(Error::other("not an RFB 3.8 server"));
        }
        watch.stream.write_all(&version)?;
        let [count] = watch.read()?;
        watch.skip(u64::from(count))?;
        // Security type None, then a shared session.
        watch.stream.write_all(&[1])?;
        if watch.read::<4>()? != [0; 4] {
            return Err(Error::other("the VNC server refused an open session"));
        }
        watch.stream.write_all(&[1])?;
        let init: [u8; 24] = watch.read()?;
        let [.., a, b, c, d] = init;
        watch.skip(u64::from(u32::from_be_bytes([a, b, c, d])))?;
        let mut set_encodings = vec![2, 0, 0, 1];
        set_encodings.extend(LED_STATE_ENCODING.to_be_bytes());
        watch.stream.write_all(&set_encodings)?;
        Ok(watch)
    }

    /// Read until the keyboard's Caps Lock light is `lit`. Fails when no report says so in time.
    pub(super) fn until_capitals_lock(&mut self, lit: bool) -> Result<()> {
        loop {
            let [kind, _, high, low] = self.read()?;
            if kind != 0 {
                return Err(Error::other(format!("an unasked-for VNC message {kind}")));
            }
            for _ in 0..u16::from_be_bytes([high, low]) {
                let [.., a, b, c, d]: [u8; 12] = self.read()?;
                let encoding = i32::from_be_bytes([a, b, c, d]);
                if encoding != LED_STATE_ENCODING {
                    return Err(Error::other(format!("a VNC rectangle encoded {encoding}")));
                }
                let [lights] = self.read()?;
                if (lights & CAPITALS_LOCK_LIT != 0) == lit {
                    return Ok(());
                }
            }
        }
    }

    fn read<const N: usize>(&mut self) -> Result<[u8; N]> {
        let mut bytes = [0; N];
        self.stream.read_exact(&mut bytes)?;
        Ok(bytes)
    }

    fn skip(&mut self, count: u64) -> Result<()> {
        std::io::copy(&mut (&self.stream).take(count), &mut std::io::sink()).map(drop)
    }
}
