//! Pure-Rust DLNA / UPnP MediaRenderer discovery (SSDP) & AVTransport casting.

use crate::downloader::build_http_client;
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket},
    sync::Mutex,
    time::{Duration, Instant},
};

const SSDP_ADDR: &str = "239.255.255.250:1900";
const SSDP_MSEARCH: &str = concat!(
    "M-SEARCH * HTTP/1.1\r\n",
    "HOST: 239.255.255.250:1900\r\n",
    "MAN: \"ssdp:discover\"\r\n",
    "MX: 2\r\n",
    "ST: urn:schemas-upnp-org:device:MediaRenderer:1\r\n\r\n"
);

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DlnaDeviceInfo {
    pub id: String,
    pub name: String,
    pub address: String,
    pub volume_supported: bool,
}

#[derive(Debug, Clone)]
struct DiscoveredDevice {
    info: DlnaDeviceInfo,
    av_transport_url: String,
    rendering_control_url: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DlnaLoadRequest {
    pub device_id: String,
    pub source_id: String,
    pub url: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub artist: String,
    #[serde(default)]
    pub album: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "operation", rename_all = "camelCase")]
pub enum DlnaCommand {
    Load {
        request: DlnaLoadRequest,
    },
    Play {
        #[serde(rename = "sourceId")]
        source_id: String,
    },
    Pause {
        #[serde(rename = "sourceId")]
        source_id: String,
    },
    Stop {
        #[serde(rename = "sourceId")]
        source_id: String,
    },
    Status {
        #[serde(rename = "sourceId")]
        source_id: String,
    },
    Seek {
        #[serde(rename = "sourceId")]
        source_id: String,
        value: f64,
    },
    Volume {
        #[serde(rename = "sourceId")]
        source_id: String,
        value: f64,
    },
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DlnaSnapshot {
    pub state: String,
    pub current_time: f64,
    pub duration: f64,
}

#[derive(Default)]
pub struct DlnaManager {
    devices: Mutex<HashMap<String, DiscoveredDevice>>,
    active_device_by_source: Mutex<HashMap<String, String>>,
}

fn is_lan_ipv4(ip: Ipv4Addr) -> bool {
    let [a, b, _, _] = ip.octets();
    a == 10 || (a == 172 && (16..=31).contains(&b)) || (a == 192 && b == 168) || (a == 169 && b == 254)
}

fn extract_header(packet: &str, name: &str) -> Option<String> {
    let prefix = format!("{}:", name.to_ascii_lowercase());
    for line in packet.lines() {
        let trimmed = line.trim();
        if trimmed.to_ascii_lowercase().starts_with(&prefix) {
            return Some(trimmed[prefix.len()..].trim().to_owned());
        }
    }
    None
}

fn extract_xml_tag(xml: &str, tag: &str) -> Option<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let start = xml.find(&open)? + open.len();
    let end = xml[start..].find(&close)? + start;
    Some(xml[start..end].trim().to_owned())
}

fn extract_service_control_url(xml: &str, service_needle: &str) -> Option<String> {
    let mut rest = xml;
    while let Some(s_start) = rest.find("<service>") {
        let after = &rest[s_start + 9..];
        let Some(s_end) = after.find("</service>") else {
            break;
        };
        let block = &after[..s_end];
        if block.contains(service_needle) {
            if let Some(url) = extract_xml_tag(block, "controlURL") {
                return Some(url);
            }
        }
        rest = &after[s_end + 10..];
    }
    None
}

fn resolve_control_url(base_location: &str, control: &str) -> Option<String> {
    let base = reqwest::Url::parse(base_location).ok()?;
    let joined = base.join(control).ok()?;
    if joined.scheme() != "http" {
        return None;
    }
    Some(joined.to_string())
}

fn escape_xml(input: &str) -> String {
    input
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
        .replace('\'', "&apos;")
}

fn format_dlna_time(seconds: f64) -> String {
    let total = seconds.max(0.0).floor() as u64;
    format!(
        "{:02}:{:02}:{:02}",
        total / 3600,
        (total / 60) % 60,
        total % 60
    )
}

fn parse_dlna_time(raw: &str) -> f64 {
    let parts: Vec<&str> = raw.trim().split(':').collect();
    if parts.len() != 3 {
        return 0.0;
    }
    let h: f64 = parts[0].parse().unwrap_or(0.0);
    let m: f64 = parts[1].parse().unwrap_or(0.0);
    let s: f64 = parts[2].parse().unwrap_or(0.0);
    h * 3600.0 + m * 60.0 + s
}

fn ssdp_probe_locations() -> Vec<(String, String)> {
    let Ok(socket) = UdpSocket::bind(SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0))) else {
        return Vec::new();
    };
    let _ = socket.set_read_timeout(Some(Duration::from_millis(350)));
    let _ = socket.send_to(SSDP_MSEARCH.as_bytes(), SSDP_ADDR);

    let mut seen = HashSet::new();
    let mut found = Vec::new();
    let deadline = Instant::now() + Duration::from_millis(1400);
    let mut buf = [0u8; 4096];

    while Instant::now() < deadline {
        match socket.recv_from(&mut buf) {
            Ok((len, src)) => {
                let IpAddr::V4(v4) = src.ip() else {
                    continue;
                };
                if !is_lan_ipv4(v4) {
                    continue;
                }
                let text = String::from_utf8_lossy(&buf[..len]);
                if let Some(location) = extract_header(&text, "location") {
                    if location.starts_with("http://") && seen.insert(location.clone()) {
                        found.push((location, v4.to_string()));
                    }
                }
            }
            Err(_) => break,
        }
    }
    found
}

impl DlnaManager {
    pub async fn discover(&self) -> Result<Vec<DlnaDeviceInfo>, String> {
        let locations = tokio::task::spawn_blocking(ssdp_probe_locations)
            .await
            .map_err(|e| e.to_string())?;
        if locations.is_empty() {
            return Ok(Vec::new());
        }

        let client = build_http_client(None)?;
        let mut discovered = Vec::new();

        for (location, addr) in locations {
            let Ok(resp) = client
                .get(&location)
                .timeout(Duration::from_secs(3))
                .send()
                .await
            else {
                continue;
            };
            let Ok(xml) = resp.text().await else {
                continue;
            };
            let Some(av_raw) = extract_service_control_url(&xml, "AVTransport:1") else {
                continue;
            };
            let Some(av_url) = resolve_control_url(&location, &av_raw) else {
                continue;
            };
            let rc_url = extract_service_control_url(&xml, "RenderingControl:1")
                .and_then(|u| resolve_control_url(&location, &u));
            let name = extract_xml_tag(&xml, "friendlyName").unwrap_or_else(|| addr.clone());
            let id = extract_xml_tag(&xml, "UDN").unwrap_or_else(|| location.clone());

            let info = DlnaDeviceInfo {
                id: id.clone(),
                name,
                address: addr,
                volume_supported: rc_url.is_some(),
            };
            discovered.push(DiscoveredDevice {
                info,
                av_transport_url: av_url,
                rendering_control_url: rc_url,
            });
        }

        let mut map = self.devices.lock().unwrap_or_else(|p| p.into_inner());
        for dev in &discovered {
            map.insert(dev.info.id.clone(), dev.clone());
        }

        Ok(discovered.into_iter().map(|d| d.info).collect())
    }

    async fn soap_call(
        client: &reqwest::Client,
        url: &str,
        service: &str,
        action: &str,
        body_inner: &str,
    ) -> Result<String, String> {
        let envelope = format!(
            "<?xml version=\"1.0\" encoding=\"utf-8\"?>\
            <s:Envelope xmlns:s=\"http://schemas.xmlsoap.org/soap/envelope/\" \
            s:encodingStyle=\"http://schemas.xmlsoap.org/soap/encoding/\">\
            <s:Body><u:{action} xmlns:u=\"{service}\">{body_inner}</u:{action}></s:Body></s:Envelope>"
        );
        let resp = client
            .post(url)
            .header("Content-Type", "text/xml; charset=\"utf-8\"")
            .header("SOAPACTION", format!("\"{service}#{action}\""))
            .timeout(Duration::from_secs(5))
            .body(envelope)
            .send()
            .await
            .map_err(|e| format!("DLNA SOAP {action} failed: {e}"))?;
        if !resp.status().is_success() {
            return Err(format!("DLNA {action} HTTP {}", resp.status().as_u16()));
        }
        resp.text()
            .await
            .map_err(|e| format!("DLNA {action} body error: {e}"))
    }

    fn device_for_source(&self, source_id: &str) -> Result<DiscoveredDevice, String> {
        let device_id = self
            .active_device_by_source
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(source_id)
            .cloned()
            .ok_or_else(|| "No active DLNA device bound to source".to_owned())?;
        self.devices
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .get(&device_id)
            .cloned()
            .ok_or_else(|| "DLNA device is no longer available".to_owned())
    }

    pub async fn execute(&self, command: DlnaCommand) -> Result<Option<DlnaSnapshot>, String> {
        let client = build_http_client(None)?;
        const AV_SVC: &str = "urn:schemas-upnp-org:service:AVTransport:1";
        const RC_SVC: &str = "urn:schemas-upnp-org:service:RenderingControl:1";

        match command {
            DlnaCommand::Load { request } => {
                let dev = self
                    .devices
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .get(&request.device_id)
                    .cloned()
                    .ok_or_else(|| "Target DLNA device not found".to_owned())?;
                self.active_device_by_source
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .insert(request.source_id.clone(), request.device_id.clone());

                let didl = format!(
                    "<DIDL-Lite xmlns=\"urn:schemas-upnp-org:metadata-1-0/DIDL-Lite/\" \
                    xmlns:dc=\"http://purl.org/dc/elements/1.1/\" \
                    xmlns:upnp=\"urn:schemas-upnp-org:metadata-1-0/upnp/\">\
                    <item id=\"0\" parentID=\"0\" restricted=\"1\">\
                    <dc:title>{}</dc:title><upnp:artist>{}</upnp:artist>\
                    <upnp:album>{}</upnp:album>\
                    <upnp:class>object.item.audioItem.musicTrack</upnp:class>\
                    <res protocolInfo=\"http-get:*:audio/mpeg:*\">{}</res>\
                    </item></DIDL-Lite>",
                    escape_xml(&request.title),
                    escape_xml(&request.artist),
                    escape_xml(&request.album),
                    escape_xml(&request.url)
                );

                let set_body = format!(
                    "<InstanceID>0</InstanceID><CurrentURI>{}</CurrentURI><CurrentURIMetaData>{}</CurrentURIMetaData>",
                    escape_xml(&request.url),
                    escape_xml(&didl)
                );
                Self::soap_call(&client, &dev.av_transport_url, AV_SVC, "SetAVTransportURI", &set_body).await?;
                Self::soap_call(
                    &client,
                    &dev.av_transport_url,
                    AV_SVC,
                    "Play",
                    "<InstanceID>0</InstanceID><Speed>1</Speed>",
                )
                .await?;
                Ok(Some(DlnaSnapshot {
                    state: "PLAYING".into(),
                    current_time: 0.0,
                    duration: 0.0,
                }))
            }
            DlnaCommand::Play { source_id } => {
                let dev = self.device_for_source(&source_id)?;
                Self::soap_call(
                    &client,
                    &dev.av_transport_url,
                    AV_SVC,
                    "Play",
                    "<InstanceID>0</InstanceID><Speed>1</Speed>",
                )
                .await?;
                Ok(None)
            }
            DlnaCommand::Pause { source_id } => {
                let dev = self.device_for_source(&source_id)?;
                Self::soap_call(
                    &client,
                    &dev.av_transport_url,
                    AV_SVC,
                    "Pause",
                    "<InstanceID>0</InstanceID>",
                )
                .await?;
                Ok(None)
            }
            DlnaCommand::Stop { source_id } => {
                let dev = self.device_for_source(&source_id)?;
                Self::soap_call(
                    &client,
                    &dev.av_transport_url,
                    AV_SVC,
                    "Stop",
                    "<InstanceID>0</InstanceID>",
                )
                .await?;
                Ok(None)
            }
            DlnaCommand::Seek { source_id, value } => {
                let dev = self.device_for_source(&source_id)?;
                let target = format_dlna_time(value);
                Self::soap_call(
                    &client,
                    &dev.av_transport_url,
                    AV_SVC,
                    "Seek",
                    &format!("<InstanceID>0</InstanceID><Unit>REL_TIME</Unit><Target>{target}</Target>"),
                )
                .await?;
                Ok(None)
            }
            DlnaCommand::Volume { source_id, value } => {
                let dev = self.device_for_source(&source_id)?;
                if let Some(rc_url) = dev.rendering_control_url.as_deref() {
                    let vol = (value.clamp(0.0, 1.0) * 100.0).round() as u32;
                    Self::soap_call(
                        &client,
                        rc_url,
                        RC_SVC,
                        "SetVolume",
                        &format!("<InstanceID>0</InstanceID><Channel>Master</Channel><DesiredVolume>{vol}</DesiredVolume>"),
                    )
                    .await?;
                }
                Ok(None)
            }
            DlnaCommand::Status { source_id } => {
                let dev = self.device_for_source(&source_id)?;
                let pos_xml = Self::soap_call(
                    &client,
                    &dev.av_transport_url,
                    AV_SVC,
                    "GetPositionInfo",
                    "<InstanceID>0</InstanceID>",
                )
                .await?;
                let tr_xml = Self::soap_call(
                    &client,
                    &dev.av_transport_url,
                    AV_SVC,
                    "GetTransportInfo",
                    "<InstanceID>0</InstanceID>",
                )
                .await?;
                let current_time = extract_xml_tag(&pos_xml, "RelTime")
                    .map(|s| parse_dlna_time(&s))
                    .unwrap_or(0.0);
                let duration = extract_xml_tag(&pos_xml, "TrackDuration")
                    .map(|s| parse_dlna_time(&s))
                    .unwrap_or(0.0);
                let state = extract_xml_tag(&tr_xml, "CurrentTransportState")
                    .unwrap_or_else(|| "STOPPED".into());
                Ok(Some(DlnaSnapshot {
                    state,
                    current_time,
                    duration,
                }))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_dlna_times_and_lan_addresses() {
        assert_eq!(format_dlna_time(3665.0), "01:01:05");
        assert_eq!(parse_dlna_time("01:01:05"), 3665.0);
        assert!(is_lan_ipv4(Ipv4Addr::new(192, 168, 1, 20)));
        assert!(is_lan_ipv4(Ipv4Addr::new(10, 0, 0, 5)));
        assert!(!is_lan_ipv4(Ipv4Addr::new(8, 8, 8, 8)));
    }
}
