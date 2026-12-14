use std::io;

use mdns_sd::{ServiceDaemon, ServiceInfo};

use super::ReceiverConfig;

pub struct Discovery {
    daemon: ServiceDaemon,
    service: String,
}

impl Discovery {
    pub fn register(config: &ReceiverConfig, port: u16) -> io::Result<Self> {
        let bits = config.advertised_feats().bits();
        let features = format!("0x{:08X},0x{:X}", bits as u32, bits >> 32);
        let device_id = config.mac_addr.to_string().to_uppercase();
        let host = format!("rairplay-{}.local.", device_id.replace(':', ""));
        let properties = [
            ("model", config.model.as_str()),
            ("protovers", "1.1"),
            ("srcvers", "770.8.1"),
            ("features", &features),
            ("deviceid", &device_id),
        ];
        let info = ServiceInfo::new(
            "_airplay._tcp.local.",
            &config.name,
            &host,
            "",
            port,
            &properties[..],
        )
        .map_err(io::Error::other)?
        .enable_addr_auto();

        let service = info.get_fullname().to_owned();
        let daemon = ServiceDaemon::new().map_err(io::Error::other)?;
        daemon.register(info).map_err(io::Error::other)?;

        Ok(Self { daemon, service })
    }
}

impl Drop for Discovery {
    fn drop(&mut self) {
        // mdns-sd 0.11 keeps its worker running when the last sender is dropped.
        let _ = self.daemon.unregister(&self.service);
        let _ = self.daemon.shutdown();
    }
}
