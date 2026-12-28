//! Wi-Fi (AP setup / STA home), sequential HTTP + HTTPS (TLS 1.3) server, mDNS (`mylamp.local`), and incremental NTP.

use core::fmt::Write as _;

use embassy_net::{
    Config, DhcpConfig, Ipv4Address, Ipv4Cidr, Runner, Stack, StackResources, StaticConfigV4,
    tcp::TcpSocket,
    udp::{PacketMetadata, UdpSocket},
};
use embassy_sync::{
    blocking_mutex::raw::CriticalSectionRawMutex,
    mutex::Mutex,
    signal::Signal,
};
use embassy_time::{Duration, Instant, Timer};
use esp_bootloader_esp_idf::{
    ota_updater::OtaUpdater,
    partitions::PARTITION_TABLE_MAX_LEN,
};
use esp_hal::{peripherals::WIFI, rng::Rng, system::software_reset};
use sha2::{Digest, Sha256};
use esp_radio::wifi::{
    AuthenticationMethodConfig, Config as WifiConfig, ControllerConfig, Interface, WifiController,
    ap::AccessPointConfig, sta::StationConfig,
};
use mylamp::{
    FajrConfig, Settings, Window, parse_minute, parse_seconds, touch::OverrideMode,
};
use static_cell::StaticCell;

const AP_SSID: &str = "MyLamp-Setup";
const AP_PASS: &str = "MyLamp-Setup";
const AP_IP: Ipv4Address = Ipv4Address::new(192, 168, 4, 1);

const NTP_PORT: u16 = 123;
const NTP_EPOCH_DELTA: u64 = 2_208_988_800; // Seconds between 1900-01-01 and 1970-01-01.
const NTP_INTERVAL_SECS: u64 = 6 * 60 * 60; // Incremental sync every 6 hours.

const MDNS_ADDR: Ipv4Address = Ipv4Address::new(224, 0, 0, 251);
const MDNS_PORT: u16 = 5353;

static SETUP_HTML: &str = include_str!("../../../setup/index.html");

/// Active Fajr alarm preview triggered from the web UI (`POST /api/fajr/test`).
#[derive(Clone, Copy)]
pub struct FajrPreview {
    pub until: Instant,
    pub alert_mode: u8,
    pub brightness: u8,
    pub warmth: u8,
}

/// Shared mutable state between the PWM loop, HTTP server, and NTP task.
pub struct SharedState {
    pub settings: Settings,
    pub clock: Option<(u32, Instant)>,
    pub fajr_anchor: Option<Instant>,
    pub local_ip: Option<Ipv4Address>,
    pub is_ap: bool,
    pub dirty: bool,
    pub manual_mode: OverrideMode,
    pub manual_brightness: u8,
    pub manual_warmth: u8,
    pub fajr_preview: Option<FajrPreview>,
}

pub static STATE: Mutex<CriticalSectionRawMutex, SharedState> = Mutex::new(SharedState {
    settings: Settings::default_const(),
    clock: None,
    fajr_anchor: None,
    local_ip: None,
    is_ap: false,
    dirty: false,
    manual_mode: OverrideMode::Auto,
    manual_brightness: 65,
    manual_warmth: 60,
    fajr_preview: None,
});

/// Signal sent whenever `auto_sync` or timezone changes so NTP wakes up once.
pub static NTP_WAKE: Signal<CriticalSectionRawMutex, ()> = Signal::new();

static STA_RESOURCES: StaticCell<StackResources<10>> = StaticCell::new();
static AP_RESOURCES: StaticCell<StackResources<5>> = StaticCell::new();

/// Shared buffer workspace + mutex so HTTP (80) and HTTPS (443) execute strictly one request at a time.
struct HttpWorkspace {
    incoming_tls: [u8; 4096],
    outgoing_tls: [u8; 4096],
    req_buf: [u8; 2048],
}

static WORKSPACE: Mutex<CriticalSectionRawMutex, HttpWorkspace> = Mutex::new(HttpWorkspace {
    incoming_tls: [0; 4096],
    outgoing_tls: [0; 4096],
    req_buf: [0; 2048],
});

/// Initialize the Wi-Fi controller and start either AP setup mode or STA home mode.
pub async fn start(
    spawner: embassy_executor::Spawner,
    wifi_peripheral: WIFI<'static>,
    initial: Settings,
) {
    {
        let mut guard = STATE.lock().await;
        guard.settings = initial;
    }

    let Ok(mut controller) = WifiController::new(wifi_peripheral, ControllerConfig::default())
    else {
        return;
    };

    if let Some((ssid, pass)) = initial.wifi_credentials() {
        let Ok(sta_ssid) = ssid.try_into() else {
            run_ap_mode(spawner, &mut controller).await;
            return;
        };
        let Ok(sta_pass) = pass.try_into() else {
            run_ap_mode(spawner, &mut controller).await;
            return;
        };
        let config = StationConfig::default()
            .with_ssid(sta_ssid)
            .with_authentication(AuthenticationMethodConfig::Wpa2Personal(sta_pass));
        if controller.set_config(&WifiConfig::Station(config)).is_err() {
            run_ap_mode(spawner, &mut controller).await;
            return;
        }

        let Some(device) = Interface::try_station() else {
            return;
        };
        let resources = STA_RESOURCES.init(StackResources::<10>::new());
        let (stack, runner) = embassy_net::new(device, Config::dhcpv4(DhcpConfig::default()), resources, seed());
        let Ok(token) = net_task(runner) else {
            return;
        };
        spawner.spawn(token);

        if controller.connect_async().await.is_ok() {
            // Wait briefly for DHCP lease.
            for _ in 0..40 {
                if stack.config_v4().is_some() {
                    break;
                }
                Timer::after_millis(250).await;
            }
            if let Some(cfg) = stack.config_v4() {
                let ip = cfg.address.address();
                {
                    let mut guard = STATE.lock().await;
                    guard.local_ip = Some(ip);
                }
                if let Ok(t) = ntp_task(stack) {
                    spawner.spawn(t);
                }
                if let Ok(t) = mdns_task(stack, ip) {
                    spawner.spawn(t);
                }
                if let Ok(t) = beacon_task(stack, ip) {
                    spawner.spawn(t);
                }
            }
            for _ in 0..2 {
                if let Ok(t) = http_task(stack, false) {
                    spawner.spawn(t);
                }
            }
            for _ in 0..2 {
                if let Ok(t) = https_task(stack, false) {
                    spawner.spawn(t);
                }
            }
            // Quiet auto-reconnect loop: sleeps until disconnect, then retries every 30s.
            loop {
                let _ = controller.wait_for_disconnect_async().await;
                Timer::after_secs(30).await;
                let _ = controller.connect_async().await;
            }
        }
        // Fallback to AP setup if home Wi-Fi connection fails.
        run_ap_mode(spawner, &mut controller).await;
    } else {
        run_ap_mode(spawner, &mut controller).await;
    }
}

#[allow(clippy::default_trait_access)]
async fn run_ap_mode(spawner: embassy_executor::Spawner, controller: &mut WifiController<'static>) {
    let Ok(ap_ssid) = AP_SSID.try_into() else {
        return;
    };
    let Ok(ap_pass) = AP_PASS.try_into() else {
        return;
    };
    let config = AccessPointConfig::default()
        .with_ssid(ap_ssid)
        .with_authentication(AuthenticationMethodConfig::Wpa2Personal(ap_pass));
    if controller
        .set_config(&WifiConfig::AccessPoint(config))
        .is_err()
    {
        return;
    }
    let Some(device) = Interface::try_access_point() else {
        return;
    };
    let resources = AP_RESOURCES.init(StackResources::<5>::new());
    let static_cfg = Config::ipv4_static(StaticConfigV4 {
        address: Ipv4Cidr::new(AP_IP, 24),
        gateway: Some(AP_IP),
        dns_servers: Default::default(),
    });
    let (stack, runner) = embassy_net::new(device, static_cfg, resources, seed());
    {
        let mut guard = STATE.lock().await;
        guard.local_ip = Some(AP_IP);
        guard.is_ap = true;
    }
    let Ok(token) = net_task(runner) else {
        return;
    };
    spawner.spawn(token);
    if let Ok(dhcp) = dhcp_server_task(stack) {
        spawner.spawn(dhcp);
    }
    http_loop(stack, true).await;
}

/// Minimal `DHCPv4` server for AP setup mode (`192.168.4.2`..`192.168.4.10`).
/// Without this, phones stall forever on "Obtaining IP address..." when joining `MyLamp-Setup`.
#[embassy_executor::task]
async fn dhcp_server_task(stack: Stack<'static>) {
    let mut rx_meta = [PacketMetadata::EMPTY; 4];
    let mut rx_buf = [0_u8; 1024];
    let mut tx_meta = [PacketMetadata::EMPTY; 4];
    let mut tx_buf = [0_u8; 1024];

    let mut socket = UdpSocket::new(stack, &mut rx_meta, &mut rx_buf, &mut tx_meta, &mut tx_buf);
    if socket.bind(67).is_err() {
        return;
    }

    let mut pkt = [0_u8; 576];
    let mut clients: [([u8; 6], u8); 8] = [([0; 6], 0); 8];
    let mut next_octet: u8 = 2;

    loop {
        let Ok((n, _)) = socket.recv_from(&mut pkt).await else {
            Timer::after_millis(50).await;
            continue;
        };
        if n < 244 || pkt[0] != 1 {
            continue; // Not a BOOTREQUEST
        }
        // DHCP magic cookie: 99.130.83.99
        if pkt[236..240] != [99, 130, 83, 99] {
            continue;
        }
        let Some(msg_type) = dhcp_msg_type(&pkt[240..n]) else {
            continue;
        };
        let reply_type: u8 = match msg_type {
            1 => 2, // DHCPDISCOVER -> DHCPOFFER
            3 => 5, // DHCPREQUEST  -> DHCPACK
            _ => continue,
        };

        let mut mac = [0_u8; 6];
        mac.copy_from_slice(&pkt[28..34]);
        let client_octet = assign_lease(&mut clients, &mut next_octet, mac);
        let offered_ip = Ipv4Address::new(192, 168, 4, client_octet);

        let mut reply = [0_u8; 300];
        reply[0] = 2; // BOOTREPLY
        reply[1] = 1; // Ethernet
        reply[2] = 6; // MAC len
        reply[4..8].copy_from_slice(&pkt[4..8]); // XID
        reply[10..12].copy_from_slice(&[0x80, 0x00]); // Broadcast flag
        reply[16..20].copy_from_slice(&offered_ip.octets()); // yiaddr
        reply[20..24].copy_from_slice(&AP_IP.octets()); // siaddr
        reply[28..34].copy_from_slice(&mac); // chaddr
        reply[236..240].copy_from_slice(&[99, 130, 83, 99]); // Magic cookie

        let mut pos = 240;
        // Option 53: DHCP Message Type
        reply[pos..pos + 3].copy_from_slice(&[53, 1, reply_type]);
        pos += 3;
        // Option 54: Server Identifier
        reply[pos..pos + 6].copy_from_slice(&[54, 4, 192, 168, 4, 1]);
        pos += 6;
        // Option 51: Lease Time (3600s)
        reply[pos..pos + 6].copy_from_slice(&[51, 4, 0, 0, 0x0e, 0x10]);
        pos += 6;
        // Option 1: Subnet Mask
        reply[pos..pos + 6].copy_from_slice(&[1, 4, 255, 255, 255, 0]);
        pos += 6;
        // Option 3: Router / Gateway
        reply[pos..pos + 6].copy_from_slice(&[3, 4, 192, 168, 4, 1]);
        pos += 6;
        // Option 6: DNS Server
        reply[pos..pos + 6].copy_from_slice(&[6, 4, 192, 168, 4, 1]);
        pos += 6;
        // End option
        reply[pos] = 255;
        pos += 1;

        let _ = socket
            .send_to(&reply[..pos], (Ipv4Address::BROADCAST, 68))
            .await;
    }
}

fn dhcp_msg_type(options: &[u8]) -> Option<u8> {
    let mut i = 0;
    while i < options.len() {
        let code = options[i];
        if code == 255 {
            break;
        }
        if code == 0 {
            i += 1;
            continue;
        }
        if i + 1 >= options.len() {
            break;
        }
        let len = usize::from(options[i + 1]);
        if code == 53 && len == 1 && i + 2 < options.len() {
            return Some(options[i + 2]);
        }
        i += 2 + len;
    }
    None
}

fn assign_lease(clients: &mut [([u8; 6], u8); 8], next_octet: &mut u8, mac: [u8; 6]) -> u8 {
    for &(existing, octet) in clients.iter() {
        if octet != 0 && existing == mac {
            return octet;
        }
    }
    let assigned = *next_octet;
    *next_octet = if assigned >= 10 { 2 } else { assigned + 1 };
    for slot in clients.iter_mut() {
        if slot.1 == 0 {
            *slot = (mac, assigned);
            return assigned;
        }
    }
    clients[0] = (mac, assigned);
    assigned
}

#[embassy_executor::task]
async fn net_task(mut runner: Runner<'static, Interface>) {
    runner.run().await;
}

#[embassy_executor::task(pool_size = 2)]
async fn http_task(stack: Stack<'static>, ap_mode: bool) {
    http_loop(stack, ap_mode).await;
}

#[embassy_executor::task(pool_size = 2)]
async fn https_task(stack: Stack<'static>, ap_mode: bool) {
    let mut rx_buf = [0_u8; 2048];
    let mut tx_buf = [0_u8; 2048];
    loop {
        let mut socket = TcpSocket::new(stack, &mut rx_buf, &mut tx_buf);
        socket.set_timeout(Some(Duration::from_secs(8)));
        if socket.accept(443).await.is_err() {
            continue;
        }
        {
            let mut ws = WORKSPACE.lock().await;
            let HttpWorkspace {
                incoming_tls,
                outgoing_tls,
                req_buf,
            } = &mut *ws;
            crate::tls::serve_https_connection(
                &mut socket,
                ap_mode,
                incoming_tls,
                outgoing_tls,
                req_buf,
            )
            .await;
        }
        let _ = socket.flush().await;
        socket.close();
        let _ = socket.flush().await;
    }
}

/// Incremental NTP task: sleeps until startup or 6-hour interval, sends a single UDP packet.
#[embassy_executor::task]
async fn ntp_task(stack: Stack<'static>) {
    let mut rx_meta = [PacketMetadata::EMPTY; 2];
    let mut rx_buf = [0_u8; 128];
    let mut tx_meta = [PacketMetadata::EMPTY; 2];
    let mut tx_buf = [0_u8; 128];

    loop {
        let time_cfg = { STATE.lock().await.settings.time_config() };
        if time_cfg.auto_sync
            && stack.is_link_up()
            && let Some(unix_secs) = query_ntp(stack, &mut rx_meta, &mut rx_buf, &mut tx_meta, &mut tx_buf).await
        {
            let local = time_cfg.local_seconds(unix_secs);
            let mut guard = STATE.lock().await;
            guard.clock = Some((local, Instant::now()));
        }
        // Sleep incrementally for 6 hours, or wake immediately if user changes time settings.
        embassy_futures::select::select(
            Timer::after_secs(NTP_INTERVAL_SECS),
            NTP_WAKE.wait(),
        )
        .await;
    }
}

async fn query_ntp(
    stack: Stack<'static>,
    rx_meta: &mut [PacketMetadata],
    rx_buf: &mut [u8],
    tx_meta: &mut [PacketMetadata],
    tx_buf: &mut [u8],
) -> Option<u64> {
    let addrs = stack
        .dns_query("pool.ntp.org", embassy_net::dns::DnsQueryType::A)
        .await
        .ok()?;
    let embassy_net::IpAddress::Ipv4(server) = *addrs.first()?;

    let mut socket = UdpSocket::new(stack, rx_meta, rx_buf, tx_meta, tx_buf);
    socket.bind(0).ok()?;

    let mut req = [0_u8; 48];
    req[0] = 0x1b; // LI=0, VN=3, Mode=3 (client)
    socket.send_to(&req, (server, NTP_PORT)).await.ok()?;

    let mut resp = [0_u8; 48];
    let recv = embassy_time::with_timeout(Duration::from_secs(3), socket.recv_from(&mut resp)).await;
    let Ok(Ok((n, _))) = recv else {
        return None;
    };
    if n < 48 {
        return None;
    }
    let tx_secs = u32::from_be_bytes([resp[40], resp[41], resp[42], resp[43]]);
    u64::from(tx_secs).checked_sub(NTP_EPOCH_DELTA)
}

/// Minimal mDNS responder answering A queries for `mylamp.local`.
fn build_mdns_reply(ip: Ipv4Address, txid: [u8; 2], unicast: bool) -> [u8; 40] {
    let query_name = b"\x06mylamp\x05local\x00";
    let mut reply = [0_u8; 40];
    reply[0..2].copy_from_slice(&txid);
    reply[2] = 0x84; // Response, Authoritative
    reply[7] = 1; // ANCOUNT = 1
    let mut pos = 12;
    reply[pos..pos + query_name.len()].copy_from_slice(query_name);
    pos += query_name.len();
    reply[pos..pos + 2].copy_from_slice(&1_u16.to_be_bytes()); // Type A
    let class: u16 = if unicast { 0x0001 } else { 0x8001 }; // IN (+ cache-flush for multicast)
    reply[pos + 2..pos + 4].copy_from_slice(&class.to_be_bytes());
    reply[pos + 4..pos + 8].copy_from_slice(&120_u32.to_be_bytes()); // TTL 120s
    reply[pos + 8..pos + 10].copy_from_slice(&4_u16.to_be_bytes()); // RDLENGTH 4
    reply[pos + 10..pos + 14].copy_from_slice(&ip.octets());
    reply
}

#[embassy_executor::task]
async fn mdns_task(stack: Stack<'static>, ip: Ipv4Address) {
    let _ = stack.join_multicast_group(MDNS_ADDR);
    let mut rx_meta = [PacketMetadata::EMPTY; 4];
    let mut rx_buf = [0_u8; 512];
    let mut tx_meta = [PacketMetadata::EMPTY; 4];
    let mut tx_buf = [0_u8; 128];

    let mut socket = UdpSocket::new(stack, &mut rx_meta, &mut rx_buf, &mut tx_meta, &mut tx_buf);
    if socket.bind(MDNS_PORT).is_err() {
        return;
    }

    // Proactively announce mylamp.local on boot so OS/browser mDNS caches learn it immediately.
    let announce = build_mdns_reply(ip, [0, 0], false);
    for _ in 0..3 {
        let _ = socket.send_to(&announce, (MDNS_ADDR, MDNS_PORT)).await;
        Timer::after_secs(1).await;
    }

    let query_name = b"\x06mylamp\x05local\x00";
    let mut pkt = [0_u8; 512];
    loop {
        let Ok((n, meta)) = socket.recv_from(&mut pkt).await else {
            Timer::after_millis(100).await;
            continue;
        };
        if n < 12 + query_name.len() + 4 {
            continue;
        }
        // Only respond to queries (QR == 0).
        if (pkt[2] & 0x80) != 0 {
            continue;
        }
        if contains_ignore_case(&pkt[12..n], query_name) {
            if meta.endpoint.port != MDNS_PORT {
                let uni = build_mdns_reply(ip, [pkt[0], pkt[1]], true);
                let _ = socket.send_to(&uni, meta.endpoint).await;
            }
            let _ = socket.send_to(&announce, (MDNS_ADDR, MDNS_PORT)).await;
        }
    }
}

#[embassy_executor::task]
async fn beacon_task(stack: Stack<'static>, ip: Ipv4Address) {
    let mut rx_buf = [0_u8; 256];
    let mut tx_buf = [0_u8; 256];
    let mut delay_secs = 2_u64;
    loop {
        Timer::after_secs(delay_secs).await;
        let ok = send_lan_beacon(stack, ip, &mut rx_buf, &mut tx_buf).await;
        delay_secs = if ok { 600 } else { 15 };
    }
}

async fn send_lan_beacon(
    stack: Stack<'static>,
    ip: Ipv4Address,
    rx_buf: &mut [u8],
    tx_buf: &mut [u8],
) -> bool {
    let Ok(addrs) = stack
        .dns_query("mylamp.omd0.dev", embassy_net::dns::DnsQueryType::A)
        .await
    else {
        return false;
    };
    let Some(embassy_net::IpAddress::Ipv4(remote)) = addrs.first().copied() else {
        return false;
    };
    let mut socket = TcpSocket::new(stack, rx_buf, tx_buf);
    socket.set_timeout(Some(Duration::from_secs(6)));
    if socket.connect((remote, 80)).await.is_err() {
        return false;
    }
    let o = ip.octets();
    let mut req = StackBuf::<160>::new();
    let _ = write!(
        req,
        "GET /api/beacon?ip={}.{}.{}.{} HTTP/1.1\r\nHost: mylamp.omd0.dev\r\nConnection: close\r\n\r\n",
        o[0], o[1], o[2], o[3]
    );
    if write_all(&mut socket, req.as_bytes()).await.is_err() {
        socket.abort();
        return false;
    }
    let _ = socket.flush().await;
    let mut resp = [0_u8; 64];
    let ok = socket.read(&mut resp).await.is_ok_and(|n| {
        n >= 12 && (&resp[..n]).windows(3).any(|w| w == b"200")
    });
    socket.close();
    ok
}

fn contains_ignore_case(haystack: &[u8], needle: &[u8]) -> bool {
    haystack
        .windows(needle.len())
        .any(|w| w.eq_ignore_ascii_case(needle))
}

pub enum ReplySink<'a, 'b, 's> {
    Plain(&'a mut TcpSocket<'s>),
    Tls(&'a mut crate::tls::TlsReplySender<'b, 's>),
}

impl ReplySink<'_, '_, '_> {
    async fn write_bytes(&mut self, data: &[u8]) -> Result<(), ()> {
        match self {
            Self::Plain(socket) => write_all(socket, data).await,
            Self::Tls(sender) => sender.write_all_plain(data).await,
        }
    }

    async fn flush(&mut self) {
        match self {
            Self::Plain(socket) => {
                let _ = socket.flush().await;
            }
            Self::Tls(sender) => sender.flush().await,
        }
    }
}

/// Inspect buffered HTTP bytes and return `Some(header_len + content_len)` once `\r\n\r\n` is present.
pub fn parsed_request_total_len(buf: &[u8]) -> Option<usize> {
    let header_end = find_subslice(buf, b"\r\n\r\n")? + 4;
    let header_str = core::str::from_utf8(&buf[..header_end]).ok()?;
    let mut content_len = 0_usize;
    for line in header_str.split("\r\n").skip(1) {
        if let Some((k, v)) = line.split_once(':')
            && k.trim().eq_ignore_ascii_case("Content-Length")
        {
            content_len = v.trim().parse().unwrap_or(0);
        }
    }
    Some(header_end.saturating_add(content_len))
}

/// Dispatch a buffered HTTP/1.1 request received over TLS.
pub async fn dispatch_http_bytes(
    tls_sender: &mut crate::tls::TlsReplySender<'_, '_>,
    ap_mode: bool,
    req_buf: &[u8],
    used: usize,
) {
    let mut sink = ReplySink::Tls(tls_sender);
    dispatch_buffered(&mut sink, ap_mode, &req_buf[..used]).await;
}

/// Strictly sequential HTTP server on port 80 sharing `WORKSPACE` with HTTPS on port 443.
async fn http_loop(stack: Stack<'static>, ap_mode: bool) {
    let mut rx_buf = [0_u8; 2048];
    let mut tx_buf = [0_u8; 2048];

    loop {
        let mut socket = TcpSocket::new(stack, &mut rx_buf, &mut tx_buf);
        socket.set_timeout(Some(Duration::from_secs(5)));
        if socket.accept(80).await.is_err() {
            continue;
        }
        {
            let mut ws_guard = WORKSPACE.lock().await;
            let ws = &mut *ws_guard;
            handle_plain_connection(&mut socket, ap_mode, &mut ws.req_buf, &mut ws.incoming_tls)
                .await;
        }
        let _ = socket.flush().await;
        socket.close();
        let _ = socket.flush().await;
    }
}

async fn handle_plain_connection(
    socket: &mut TcpSocket<'_>,
    ap_mode: bool,
    req_buf: &mut [u8],
    ota_sector_buf: &mut [u8; 4096],
) {
    let mut used = 0;
    let header_end = loop {
        if used >= req_buf.len() {
            let mut sink = ReplySink::Plain(socket);
            let _ = send_reply(&mut sink, "400 Bad Request", "text/plain", b"Request too large").await;
            return;
        }
        match socket.read(&mut req_buf[used..]).await {
            Ok(0) | Err(_) => return,
            Ok(n) => {
                used += n;
                if let Some(pos) = find_subslice(&req_buf[..used], b"\r\n\r\n") {
                    break pos + 4;
                }
            }
        }
    };

    // Stream large OTA firmware uploads directly to the inactive OTA partition.
    if !ap_mode && req_buf[..header_end].starts_with(b"POST /api/ota ") {
        handle_ota_upload(socket, req_buf, header_end, used, ota_sector_buf).await;
        return;
    }

    let Some(total_needed) = parsed_request_total_len(&req_buf[..used]) else {
        let mut sink = ReplySink::Plain(socket);
        let _ = send_reply(&mut sink, "400 Bad Request", "text/plain", b"Invalid header").await;
        return;
    };

    if total_needed > req_buf.len() {
        let mut sink = ReplySink::Plain(socket);
        let _ = send_reply(&mut sink, "413 Payload Too Large", "text/plain", b"Body too large").await;
        return;
    }
    while used < total_needed {
        match socket.read(&mut req_buf[used..total_needed]).await {
            Ok(0) | Err(_) => return,
            Ok(n) => used += n,
        }
    }

    let mut sink = ReplySink::Plain(socket);
    dispatch_buffered(&mut sink, ap_mode, &req_buf[..total_needed]).await;
}

fn parse_hex_sha256(hex: &str) -> Option<[u8; 32]> {
    if hex.len() != 64 || !hex.is_ascii() {
        return None;
    }
    let mut out = [0_u8; 32];
    for (chunk, dst) in hex.as_bytes().as_chunks::<2>().0.iter().zip(&mut out) {
        *dst = u8::from_str_radix(core::str::from_utf8(chunk).ok()?, 16).ok()?;
    }
    Some(out)
}

async fn handle_ota_upload(
    socket: &mut TcpSocket<'_>,
    req_buf: &[u8],
    header_end: usize,
    initial_used: usize,
    sector_buf: &mut [u8; 4096],
) {
    const MIN_OTA_BYTES: usize = 64 * 1024;
    const MAX_OTA_BYTES: usize = 0x001f_0000;

    let Ok(header_str) = core::str::from_utf8(&req_buf[..header_end]) else {
        let mut sink = ReplySink::Plain(socket);
        let _ = send_reply(&mut sink, "400 Bad Request", "text/plain", b"Invalid header").await;
        return;
    };
    let mut content_len = 0_usize;
    let mut expected_sha: Option<[u8; 32]> = None;
    for line in header_str.split("\r\n").skip(1) {
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim();
            let val = v.trim();
            if key.eq_ignore_ascii_case("Content-Length") {
                content_len = val.parse().unwrap_or(0);
            } else if key.eq_ignore_ascii_case("X-Ota-Sha256") {
                expected_sha = parse_hex_sha256(val);
                if expected_sha.is_none() {
                    let mut sink = ReplySink::Plain(socket);
                    let _ = send_reply(&mut sink, "400 Bad Request", "text/plain", b"Invalid SHA256").await;
                    return;
                }
            }
        }
    }
    if !(MIN_OTA_BYTES..=MAX_OTA_BYTES).contains(&content_len) {
        let mut sink = ReplySink::Plain(socket);
        let _ = send_reply(&mut sink, "400 Bad Request", "text/plain", b"Invalid image size").await;
        return;
    }

    socket.set_timeout(Some(Duration::from_secs(30)));

    let mut flash_guard = crate::storage::FLASH.lock().await;
    let Some(flash) = flash_guard.as_mut() else {
        let mut sink = ReplySink::Plain(socket);
        let _ = send_reply(&mut sink, "500 Internal Server Error", "text/plain", b"Flash unavailable").await;
        return;
    };

    let mut pt_buf = [0_u8; PARTITION_TABLE_MAX_LEN];
    let Ok(mut ota) = OtaUpdater::new(flash, &mut pt_buf) else {
        let mut sink = ReplySink::Plain(socket);
        let _ = send_reply(&mut sink, "500 Internal Server Error", "text/plain", b"OTA table error").await;
        return;
    };

    let write_result: Result<[u8; 32], &'static str> = {
        let Ok((mut part, _next_slot)) = ota.next_partition() else {
            let mut sink = ReplySink::Plain(socket);
            let _ = send_reply(&mut sink, "500 Internal Server Error", "text/plain", b"No OTA slot").await;
            return;
        };

        let mut hasher = Sha256::new();
        let mut received = 0_usize;
        let mut sector_len = 0_usize;
        let mut write_offset = 0_u32;
        let mut first_byte_checked = false;
        let mut err_msg: Option<&'static str> = None;

        // Process any body bytes already read alongside headers.
        let initial_body = &req_buf[header_end..initial_used.min(header_end + content_len)];
        let mut chunk_buf = [0_u8; 1024];
        let mut feed_slice = |slice: &[u8]| -> Result<(), &'static str> {
            if slice.is_empty() {
                return Ok(());
            }
            if !first_byte_checked {
                first_byte_checked = true;
                if slice[0] != 0xE9 {
                    return Err("Not an ESP32 image (bad magic)");
                }
            }
            hasher.update(slice);
            let mut idx = 0;
            while idx < slice.len() {
                let take = (4096 - sector_len).min(slice.len() - idx);
                sector_buf[sector_len..sector_len + take].copy_from_slice(&slice[idx..idx + take]);
                sector_len += take;
                idx += take;
                if sector_len == 4096 {
                    part.erase(write_offset, write_offset + 4096)
                        .map_err(|_| "Flash erase failed")?;
                    part.write(write_offset, sector_buf)
                        .map_err(|_| "Flash write failed")?;
                    write_offset += 4096;
                    sector_len = 0;
                }
            }
            Ok(())
        };

        if let Err(e) = feed_slice(initial_body) {
            err_msg = Some(e);
        } else {
            received += initial_body.len();
        }

        while err_msg.is_none() && received < content_len {
            let want = chunk_buf.len().min(content_len - received);
            match socket.read(&mut chunk_buf[..want]).await {
                Ok(0) => {
                    err_msg = Some("Truncated upload");
                }
                Ok(n) => {
                    if let Err(e) = feed_slice(&chunk_buf[..n]) {
                        err_msg = Some(e);
                    } else {
                        received += n;
                    }
                }
                Err(_) => {
                    err_msg = Some("Network read timeout");
                }
            }
        }

        if err_msg.is_none() && sector_len > 0 {
            sector_buf[sector_len..4096].fill(0xFF);
            if part.erase(write_offset, write_offset + 4096).is_err() {
                err_msg = Some("Flash erase failed");
            } else if part.write(write_offset, sector_buf).is_err() {
                err_msg = Some("Flash write failed");
            }
        }

        if let Some(e) = err_msg {
            Err(e)
        } else if received != content_len {
            Err("Incomplete image")
        } else {
            let digest: [u8; 32] = hasher.finalize().into();
            Ok(digest)
        }
    };

    let digest = match write_result {
        Ok(d) => d,
        Err(msg) => {
            let mut sink = ReplySink::Plain(socket);
            let _ = send_reply(&mut sink, "400 Bad Request", "text/plain", msg.as_bytes()).await;
            return;
        }
    };

    if let Some(expected) = expected_sha
        && expected != digest
    {
        let mut sink = ReplySink::Plain(socket);
        let _ = send_reply(&mut sink, "400 Bad Request", "text/plain", b"SHA256 mismatch").await;
        return;
    }

    if ota.activate_next_partition().is_err() {
        let mut sink = ReplySink::Plain(socket);
        let _ = send_reply(&mut sink, "500 Internal Server Error", "text/plain", b"OTA activate failed").await;
        return;
    }
    drop(flash_guard);

    let mut sink = ReplySink::Plain(socket);
    let _ = send_reply(&mut sink, "200 OK", "text/plain", b"OTA OK, rebooting...\n").await;
    sink.flush().await;
    Timer::after_millis(300).await;
    software_reset();
}

async fn dispatch_buffered(sink: &mut ReplySink<'_, '_, '_>, ap_mode: bool, raw: &[u8]) {
    let Some(pos) = find_subslice(raw, b"\r\n\r\n") else {
        let _ = send_reply(sink, "400 Bad Request", "text/plain", b"Request too large").await;
        return;
    };
    let header_end = pos + 4;
    let Ok(header_str) = core::str::from_utf8(&raw[..header_end]) else {
        let _ = send_reply(sink, "400 Bad Request", "text/plain", b"Invalid header").await;
        return;
    };

    let mut lines = header_str.split("\r\n");
    let Some(req_line) = lines.next() else {
        return;
    };
    let mut parts = req_line.split(' ');
    let (Some(method), Some(path)) = (parts.next(), parts.next()) else {
        return;
    };

    let mut content_len = 0_usize;
    let mut has_setup_hdr = false;
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            let key = k.trim();
            let val = v.trim();
            if key.eq_ignore_ascii_case("Content-Length") {
                content_len = val.parse().unwrap_or(0);
            } else if key.eq_ignore_ascii_case("X-Setup") {
                has_setup_hdr = true;
            }
        }
    }

    if header_end.saturating_add(content_len) > raw.len() {
        let _ = send_reply(sink, "413 Payload Too Large", "text/plain", b"Body too large").await;
        return;
    }
    let body = &raw[header_end..header_end + content_len];

    if ap_mode {
        handle_ap_request(sink, method, path, has_setup_hdr, body).await;
    } else {
        handle_sta_request(sink, method, path, body).await;
    }
}

async fn handle_ap_request(
    sink: &mut ReplySink<'_, '_, '_>,
    method: &str,
    path: &str,
    has_setup_hdr: bool,
    body: &[u8],
) {
    if method == "GET" && (path == "/" || path == "/index.html") {
        let _ = send_reply(sink, "200 OK", "text/html; charset=utf-8", SETUP_HTML.as_bytes()).await;
        return;
    }
    if method == "GET" && path == "/ca.crt" {
        let _ = send_reply(sink, "200 OK", "application/x-x509-ca-cert", crate::tls::CA_CRT_PEM).await;
        return;
    }
    if method == "POST" && path == "/wifi" {
        if !has_setup_hdr {
            let _ = send_reply(sink, "400 Bad Request", "text/plain", b"Missing X-Setup header").await;
            return;
        }
        let Ok(text) = core::str::from_utf8(body) else {
            let _ = send_reply(sink, "400 Bad Request", "text/plain", b"Invalid UTF-8").await;
            return;
        };
        let Some((ssid, pass)) = text.split_once('\n') else {
            let _ = send_reply(sink, "400 Bad Request", "text/plain", b"Expected ssid\\npassword").await;
            return;
        };
        let saved = {
            let mut guard = STATE.lock().await;
            if let Some(next) = guard.settings.with_wifi(ssid, pass) {
                guard.settings = next;
                guard.dirty = true;
                true
            } else {
                false
            }
        };
        if !saved {
            let _ = send_reply(
                sink,
                "400 Bad Request",
                "text/plain",
                b"SSID: 1-32 bytes. Password: 8-63 bytes.",
            )
            .await;
            return;
        }
        let _ = send_reply(
            sink,
            "200 OK",
            "text/plain; charset=utf-8",
            b"Saved. Restarting to join your home Wi-Fi. Open http://mylamp.local/",
        )
        .await;
        sink.flush().await;
        Timer::after_millis(600).await;
        software_reset();
    }
    let _ = send_reply(sink, "404 Not Found", "text/plain", b"Not found").await;
}

#[allow(clippy::too_many_lines)]
async fn handle_sta_request(
    sink: &mut ReplySink<'_, '_, '_>,
    method: &str,
    path: &str,
    body: &[u8],
) {
    if method == "OPTIONS" {
        let _ = send_reply(sink, "204 No Content", "text/plain", b"").await;
        return;
    }
    if method == "GET" && path == "/ca.crt" {
        let _ = send_reply(sink, "200 OK", "application/x-x509-ca-cert", crate::tls::CA_CRT_PEM).await;
        return;
    }
    if method == "GET" && path == "/api/state" {
        let mut buf = StackBuf::<1280>::new();
        {
            let guard = STATE.lock().await;
            let cfg = guard.settings.time_config();
            let (synced, secs) = match guard.clock {
                Some((start, at)) => (true, (u64::from(start) + at.elapsed().as_secs()) % 86_400),
                None => (false, 0),
            };
            let h = secs / 3600;
            let m = (secs % 3600) / 60;
            let s = secs % 60;
            if let Some(ip) = guard.local_ip {
                let o = ip.octets();
                let _ = write!(buf, "{{\"ip\":\"{}.{}.{}.{}\",", o[0], o[1], o[2], o[3]);
            } else {
                let _ = buf.write_str("{\"ip\":null,");
            }
            let _ = write!(
                buf,
                "\"synced\":{synced},\"clock\":\"{h:02}:{m:02}:{s:02}\",\"autoSync\":{},\"tzOffsetMin\":{},\"intervals\":[",
                cfg.auto_sync, cfg.tz_offset_min
            );
            for (i, w) in guard.settings.schedule_windows().enumerate() {
                if i > 0 {
                    let _ = buf.write_str(",");
                }
                let _ = write!(
                    buf,
                    "{{\"start\":\"{:02}:{:02}\",\"end\":\"{:02}:{:02}\",\"brightness\":{},\"warmth\":{}}}",
                    w.start / 60,
                    w.start % 60,
                    w.end / 60,
                    w.end % 60,
                    w.brightness,
                    w.warmth
                );
            }
            let _ = buf.write_str("],\"fajr\":");
            let f = guard.settings.fajr_config();
            let fajr_mode = match f.alert_mode {
                0 => "steady",
                2 => "flash",
                _ => "pulse",
            };
            let _ = write!(
                buf,
                "{{\"enabled\":{},\"pulse\":{},\"mode\":\"{fajr_mode}\",\"offsetMin\":{},\"durationMin\":{},\"brightness\":{},\"warmth\":{},\"days\":[",
                f.enabled,
                f.alert_mode != 0,
                f.offset_min,
                f.duration_min,
                f.brightness,
                f.warmth
            );
            for (i, day) in f.days.iter().enumerate().take(usize::from(f.count)) {
                if i > 0 {
                    let _ = buf.write_str(",");
                }
                let _ = write!(buf, "{day}");
            }
            let mode_str = match guard.manual_mode {
                OverrideMode::Auto => "auto",
                OverrideMode::ForceOn => "on",
                OverrideMode::ForceOff => "off",
            };
            let _ = write!(
                buf,
                "]}},\"manual\":{{\"mode\":\"{mode_str}\",\"brightness\":{},\"warmth\":{}}}}}",
                guard.manual_brightness, guard.manual_warmth
            );
        }
        let _ = send_reply(sink, "200 OK", "application/json", buf.as_bytes()).await;
        return;
    }

    if method == "POST" && path == "/api/manual" {
        let Ok(text) = core::str::from_utf8(body) else {
            let _ = send_reply(sink, "400 Bad Request", "text/plain", b"Invalid UTF-8").await;
            return;
        };
        let Some(mode_str) = json_str(text, "mode") else {
            let _ = send_reply(sink, "400 Bad Request", "text/plain", b"Missing mode").await;
            return;
        };
        let mode = match mode_str {
            "on" => OverrideMode::ForceOn,
            "off" => OverrideMode::ForceOff,
            "auto" => OverrideMode::Auto,
            _ => {
                let _ = send_reply(sink, "400 Bad Request", "text/plain", b"Invalid mode").await;
                return;
            }
        };
        let brightness = match json_i32(text, "brightness") {
            Some(v) if (1..=100).contains(&v) => Some(u8::try_from(v).unwrap_or(65)),
            Some(_) => {
                let _ =
                    send_reply(sink, "400 Bad Request", "text/plain", b"Invalid brightness").await;
                return;
            }
            None => None,
        };
        let warmth = match json_i32(text, "warmth") {
            Some(v) if (0..=100).contains(&v) => Some(u8::try_from(v).unwrap_or(60)),
            Some(_) => {
                let _ = send_reply(sink, "400 Bad Request", "text/plain", b"Invalid warmth").await;
                return;
            }
            None => None,
        };
        {
            let mut guard = STATE.lock().await;
            guard.manual_mode = mode;
            if let Some(b) = brightness {
                guard.manual_brightness = b;
            }
            if let Some(w) = warmth {
                guard.manual_warmth = w;
            }
        }
        let _ = send_reply(sink, "200 OK", "text/plain", b"OK").await;
        return;
    }

    if method == "POST" && path == "/api/fajr/test" {
        let Ok(text) = core::str::from_utf8(body) else {
            let _ = send_reply(sink, "400 Bad Request", "text/plain", b"Invalid UTF-8").await;
            return;
        };
        let active = json_bool(text, "active").unwrap_or(true);
        if !active {
            let mut guard = STATE.lock().await;
            guard.fajr_preview = None;
            let _ = send_reply(sink, "200 OK", "text/plain", b"OK").await;
            return;
        }
        let alert_mode = match json_str(text, "mode") {
            Some("steady") => 0,
            Some("flash") => 2,
            Some("pulse") | None => 1,
            Some(_) => {
                let _ = send_reply(sink, "400 Bad Request", "text/plain", b"Invalid mode").await;
                return;
            }
        };
        let brightness = u8::try_from(json_i32(text, "brightness").unwrap_or(75)).unwrap_or(75);
        let warmth = u8::try_from(json_i32(text, "warmth").unwrap_or(60)).unwrap_or(60);
        if brightness == 0 || brightness > 100 || warmth > 100 {
            let _ = send_reply(sink, "400 Bad Request", "text/plain", b"Invalid range").await;
            return;
        }
        {
            let mut guard = STATE.lock().await;
            guard.fajr_preview = Some(FajrPreview {
                until: Instant::now() + Duration::from_secs(10),
                alert_mode,
                brightness,
                warmth,
            });
        }
        let _ = send_reply(sink, "200 OK", "text/plain", b"OK").await;
        return;
    }

    if method == "POST" && path == "/api/fajr" {
        let Ok(text) = core::str::from_utf8(body) else {
            let _ = send_reply(sink, "400 Bad Request", "text/plain", b"Invalid UTF-8").await;
            return;
        };
        let Some(cfg) = parse_fajr_json(text) else {
            let _ = send_reply(sink, "400 Bad Request", "text/plain", b"Invalid Fajr config").await;
            return;
        };
        let updated = {
            let mut guard = STATE.lock().await;
            if let Some(next) = guard.settings.with_fajr(cfg) {
                guard.settings = next;
                guard.fajr_anchor = Some(Instant::now());
                guard.dirty = true;
                true
            } else {
                false
            }
        };
        if !updated {
            let _ = send_reply(sink, "400 Bad Request", "text/plain", b"Invalid Fajr range").await;
            return;
        }
        let _ = send_reply(sink, "200 OK", "text/plain", b"OK").await;
        return;
    }

    if method == "POST" && path == "/api/clock" {
        let Ok(text) = core::str::from_utf8(body) else {
            let _ = send_reply(sink, "400 Bad Request", "text/plain", b"Invalid UTF-8").await;
            return;
        };
        let Some(secs) = json_str(text, "clock").and_then(parse_seconds) else {
            let _ = send_reply(sink, "400 Bad Request", "text/plain", b"Invalid clock").await;
            return;
        };
        let mut guard = STATE.lock().await;
        guard.clock = Some((secs, Instant::now()));
        let _ = send_reply(sink, "200 OK", "text/plain", b"OK").await;
        return;
    }

    if method == "POST" && path == "/api/settings" {
        let Ok(text) = core::str::from_utf8(body) else {
            let _ = send_reply(sink, "400 Bad Request", "text/plain", b"Invalid UTF-8").await;
            return;
        };
        let Some(auto_sync) = json_bool(text, "autoSync") else {
            let _ = send_reply(sink, "400 Bad Request", "text/plain", b"Missing autoSync").await;
            return;
        };
        let Some(tz_i32) = json_i32(text, "tzOffsetMin") else {
            let _ = send_reply(sink, "400 Bad Request", "text/plain", b"Missing tzOffsetMin").await;
            return;
        };
        let Ok(tz) = i16::try_from(tz_i32) else {
            let _ = send_reply(sink, "400 Bad Request", "text/plain", b"Invalid tzOffsetMin").await;
            return;
        };
        let updated = {
            let mut guard = STATE.lock().await;
            if let Some(next) = guard.settings.with_time_config(auto_sync, tz) {
                guard.settings = next;
                guard.dirty = true;
                true
            } else {
                false
            }
        };
        if !updated {
            let _ = send_reply(sink, "400 Bad Request", "text/plain", b"Timezone out of range").await;
            return;
        }
        NTP_WAKE.signal(());
        let _ = send_reply(sink, "200 OK", "text/plain", b"OK").await;
        return;
    }

    if method == "POST" && path == "/api/schedule" {
        let Ok(text) = core::str::from_utf8(body) else {
            let _ = send_reply(sink, "400 Bad Request", "text/plain", b"Invalid UTF-8").await;
            return;
        };
        let clock_update = json_str(text, "clock").and_then(parse_seconds);
        let Some(windows) = parse_intervals_json(text) else {
            let _ = send_reply(sink, "400 Bad Request", "text/plain", b"Invalid schedule").await;
            return;
        };
        let (items, count) = windows;
        let updated = {
            let mut guard = STATE.lock().await;
            if let Some(next) = guard.settings.with_schedule_windows(&items[..count]) {
                guard.settings = next;
                guard.dirty = true;
                if let Some(secs) = clock_update {
                    guard.clock = Some((secs, Instant::now()));
                }
                true
            } else {
                false
            }
        };
        if !updated {
            let _ = send_reply(sink, "400 Bad Request", "text/plain", b"Overlapping or invalid intervals").await;
            return;
        }
        let _ = send_reply(sink, "200 OK", "text/plain", b"OK").await;
        return;
    }

    #[cfg(feature = "web")]
    if method == "GET" {
        let asset_path = if path == "/" { "/index.html" } else { path };
        if let Some((_, mime, bytes)) = crate::web::FILES.iter().find(|(p, _, _)| *p == asset_path)
        {
            let _ = send_reply(sink, "200 OK", mime, bytes).await;
            return;
        }
    }

    let _ = send_reply(sink, "404 Not Found", "text/plain", b"Not found").await;
}

async fn send_reply(
    sink: &mut ReplySink<'_, '_, '_>,
    status: &str,
    content_type: &str,
    body: &[u8],
) -> Result<(), ()> {
    let mut header = StackBuf::<384>::new();
    let extra = if content_type == "application/x-x509-ca-cert" {
        "Content-Disposition: attachment; filename=\"mylamp-ca.crt\"\r\n"
    } else {
        ""
    };
    let _ = write!(
        header,
        "HTTP/1.1 {status}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\n{extra}Access-Control-Allow-Origin: *\r\nAccess-Control-Allow-Methods: GET, POST, OPTIONS\r\nAccess-Control-Allow-Headers: Content-Type\r\nAccess-Control-Allow-Private-Network: true\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n",
        body.len()
    );
    sink.write_bytes(header.as_bytes()).await?;
    sink.write_bytes(body).await
}

async fn write_all(socket: &mut TcpSocket<'_>, mut data: &[u8]) -> Result<(), ()> {
    while !data.is_empty() {
        let n = socket.write(data).await.map_err(|_| ())?;
        if n == 0 {
            return Err(());
        }
        data = &data[n..];
    }
    Ok(())
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn seed() -> u64 {
    let rng = Rng::new();
    let hi = u64::from(rng.random());
    let lo = u64::from(rng.random());
    (hi << 32) | lo
}

/// Minimal fixed-size formatting buffer (`no_std`, zero heap).
struct StackBuf<const N: usize> {
    buf: [u8; N],
    len: usize,
}

impl<const N: usize> StackBuf<N> {
    const fn new() -> Self {
        Self {
            buf: [0; N],
            len: 0,
        }
    }

    fn as_bytes(&self) -> &[u8] {
        &self.buf[..self.len]
    }
}

impl<const N: usize> core::fmt::Write for StackBuf<N> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let bytes = s.as_bytes();
        let avail = N.saturating_sub(self.len);
        let take = bytes.len().min(avail);
        self.buf[self.len..self.len + take].copy_from_slice(&bytes[..take]);
        self.len += take;
        Ok(())
    }
}

fn json_value<'a>(json: &'a str, key: &str) -> Option<&'a str> {
    let mut rest = json;
    loop {
        let q = rest.find('"')?;
        rest = &rest[q + 1..];
        let end = rest.find('"')?;
        let name = &rest[..end];
        rest = &rest[end + 1..];
        if name == key {
            let trimmed = rest.trim_start();
            let after_colon = trimmed.strip_prefix(':')?;
            return Some(after_colon.trim_start());
        }
    }
}

fn json_str<'a>(json: &'a str, key: &str) -> Option<&'a str> {
    let val = json_value(json, key)?;
    let inner = val.strip_prefix('"')?;
    let end = inner.find('"')?;
    Some(&inner[..end])
}

fn json_bool(json: &str, key: &str) -> Option<bool> {
    let val = json_value(json, key)?;
    if val.starts_with("true") {
        Some(true)
    } else if val.starts_with("false") {
        Some(false)
    } else {
        None
    }
}

fn json_i32(json: &str, key: &str) -> Option<i32> {
    let val = json_value(json, key)?;
    let end = val
        .find(|c: char| !c.is_ascii_digit() && c != '-')
        .unwrap_or(val.len());
    val[..end].parse().ok()
}

fn parse_fajr_json(json: &str) -> Option<FajrConfig> {
    let enabled = json_bool(json, "enabled")?;
    let alert_mode = match json_str(json, "mode") {
        Some("steady") => 0,
        Some("pulse") => 1,
        Some("flash") => 2,
        Some(_) => return None,
        None => u8::from(json_bool(json, "pulse").unwrap_or(true)),
    };
    let offset_min = i8::try_from(json_i32(json, "offsetMin").unwrap_or(0)).ok()?;
    let duration_min = u8::try_from(json_i32(json, "durationMin").unwrap_or(15)).ok()?;
    let brightness = u8::try_from(json_i32(json, "brightness").unwrap_or(70)).ok()?;
    let warmth = u8::try_from(json_i32(json, "warmth").unwrap_or(65)).ok()?;

    let mut days = [0_u16; 7];
    let mut count = 0_u8;
    if let Some(arr) = json_value(json, "days").and_then(|v| v.strip_prefix('[')) {
        let end = arr.find(']')?;
        let inner = arr[..end].trim();
        if !inner.is_empty() {
            for item in inner.split(',') {
                if usize::from(count) >= 7 {
                    break;
                }
                let val: u16 = item.trim().parse().ok()?;
                if val >= 1440 {
                    return None;
                }
                days[usize::from(count)] = val;
                count += 1;
            }
        }
    }

    let cfg = FajrConfig {
        enabled,
        alert_mode,
        offset_min,
        duration_min,
        brightness,
        warmth,
        count,
        days,
    };
    cfg.valid().then_some(cfg)
}

fn parse_intervals_json(json: &str) -> Option<([Window; 12], usize)> {
    let after_key = json_value(json, "intervals")?;
    let mut rest = after_key.strip_prefix('[')?;
    let mut out = [Window::default(); 12];
    let mut count = 0;

    loop {
        rest = rest.trim_start();
        if rest.starts_with(']') {
            return Some((out, count));
        }
        if count >= 12 {
            return None;
        }
        let obj_start = rest.find('{')?;
        let obj_rest = &rest[obj_start + 1..];
        let obj_end = obj_rest.find('}')?;
        let obj = &obj_rest[..obj_end];
        let start = parse_minute(json_str(obj, "start")?)?;
        let end = parse_minute(json_str(obj, "end")?)?;
        let brightness = u16::try_from(json_i32(obj, "brightness")?).ok()?;
        let warmth = u16::try_from(json_i32(obj, "warmth")?).ok()?;
        out[count] = Window {
            start,
            end,
            brightness,
            warmth,
        };
        count += 1;
        rest = &obj_rest[obj_end + 1..];
        rest = rest.trim_start();
        if let Some(after_comma) = rest.strip_prefix(',') {
            rest = after_comma;
        }
    }
}
