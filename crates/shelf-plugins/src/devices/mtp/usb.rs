//! Talking to an MTP device over USB bulk endpoints.

use std::time::Duration;

use anyhow::{Context, Result, anyhow, bail};
use nusb::MaybeFuture;
use nusb::descriptors::TransferType;
use nusb::transfer::{Buffer, Bulk, Direction, In, Out};

use super::ptp::Transport;

const TIMEOUT: Duration = Duration::from_secs(20);
/// Bytes per USB transfer; a multiple of every bulk packet size.
const CHUNK: usize = 256 * 1024;

/// Whether a USB interface speaks MTP: still-image class 6/1/1, or vendor class named "MTP"
/// (Android before it switched to the standard class).
pub fn is_mtp(class: u8, subclass: u8, protocol: u8, name: Option<&str>) -> bool {
    (class, subclass, protocol) == (6, 1, 1) || (class == 0xFF && name.is_some_and(|n| n.contains("MTP")))
}

pub struct UsbTransport {
    out: nusb::Endpoint<Bulk, Out>,
    input: nusb::Endpoint<Bulk, In>,
    /// Bytes received past the end of the last container.
    pending: Vec<u8>,
}

impl UsbTransport {
    pub fn open(info: &nusb::DeviceInfo) -> Result<UsbTransport> {
        let iface_info = info
            .interfaces()
            .find(|i| is_mtp(i.class(), i.subclass(), i.protocol(), i.interface_string()))
            .ok_or_else(|| anyhow!("device has no MTP interface"))?;
        let device = info.open().wait().context("opening the USB device (on Linux this needs a udev rule granting access)")?;
        let iface = device
            .detach_and_claim_interface(iface_info.interface_number())
            .wait()
            .context("claiming the MTP interface; another program, such as a file manager, may be using the device")?;
        let desc = iface.descriptor().ok_or_else(|| anyhow!("MTP interface has no descriptor"))?;
        let bulk = |dir: Direction| {
            desc.endpoints().find(|e| e.transfer_type() == TransferType::Bulk && e.direction() == dir).map(|e| e.address())
        };
        let (Some(out_addr), Some(in_addr)) = (bulk(Direction::Out), bulk(Direction::In)) else {
            bail!("MTP interface lacks bulk endpoints");
        };
        Ok(UsbTransport { out: iface.endpoint(out_addr)?, input: iface.endpoint(in_addr)?, pending: Vec::new() })
    }

    fn read_some(&mut self) -> Result<Vec<u8>> {
        let mut buf = Buffer::new(CHUNK);
        buf.set_requested_len(CHUNK);
        let done = self.input.transfer_blocking(buf, TIMEOUT);
        Ok(done.into_result().context("reading from the device")?.into_vec())
    }
}

impl Transport for UsbTransport {
    fn send(&mut self, container: &[u8]) -> Result<()> {
        for chunk in container.chunks(CHUNK) {
            let mut buf = Buffer::new(chunk.len());
            buf.extend_from_slice(chunk);
            self.out.transfer_blocking(buf, TIMEOUT).into_result().context("writing to the device")?;
        }
        // A transfer that ends on a packet boundary needs an empty packet to mark its end.
        if container.len().is_multiple_of(self.out.max_packet_size()) {
            self.out.transfer_blocking(Buffer::new(0), TIMEOUT).into_result().context("writing to the device")?;
        }
        Ok(())
    }

    fn receive(&mut self) -> Result<Vec<u8>> {
        let mut got = std::mem::take(&mut self.pending);
        // Empty reads are end-of-transfer markers left from the previous container.
        while got.len() < 4 {
            got.extend(self.read_some()?);
        }
        let len = u32::from_le_bytes(got[0..4].try_into()?) as usize;
        while got.len() < len {
            got.extend(self.read_some()?);
        }
        self.pending = got.split_off(len.max(12).min(got.len()));
        Ok(got)
    }
}
