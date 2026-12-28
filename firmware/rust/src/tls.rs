//! Async TCP wrapper around our zero-heap RFC 8446 TLS 1.3 engine (`mylamp::tls13`).

use embassy_net::tcp::TcpSocket;
use esp_hal::rng::Rng;
use mylamp::tls13::{TrafficCipher, accept_client_hello};

/// Public PEM Root CA certificate served at `GET /ca.crt` so users can trust `https://mylamp.local/`.
pub static CA_CRT_PEM: &[u8] = include_bytes!("../../../keys/tls/ca.crt");

static SERVER_CERT_0: &[u8] = include_bytes!("../../../keys/tls/le-cert-0.der");
static SERVER_CERT_1: &[u8] = include_bytes!("../../../keys/tls/le-cert-1.der");
static SERVER_CERT_2: &[u8] = include_bytes!("../../../keys/tls/le-cert-2.der");
static SERVER_CERT_3: &[u8] = include_bytes!("../../../keys/tls/le-cert-3.der");
static SERVER_KEY_RAW: &[u8; 32] = include_bytes!("../../../keys/tls/le-server.key.raw");

/// Complete a TLS 1.3 handshake on `socket`, decrypt one HTTP/1.1 request into `req_buf`,
/// stream the encrypted HTTP response in 1 KB chunks, and send `close_notify`.
pub async fn serve_https_connection(
    socket: &mut TcpSocket<'_>,
    ap_mode: bool,
    incoming: &mut [u8; 4096],
    outgoing: &mut [u8; 4096],
    req_buf: &mut [u8; 2048],
) {
    let mut in_used = 0_usize;

    // 1. Read the complete ClientHello record.
    let Some(ch_rec_len) = read_one_tls_record(socket, incoming, &mut in_used).await else {
        return;
    };

    let mut random_64 = [0_u8; 64];
    Rng::new().read(&mut random_64);

    let Some((flight_len, mut session)) = accept_client_hello(
        &incoming[..ch_rec_len],
        random_64,
        &[SERVER_CERT_0, SERVER_CERT_1, SERVER_CERT_2, SERVER_CERT_3],
        SERVER_KEY_RAW,
        outgoing,
    ) else {
        return;
    };
    discard_front(incoming, &mut in_used, ch_rec_len);

    // 2. Transmit ServerHello + CCS + EncryptedExtensions + Certificate + CertificateVerify + Finished.
    if write_all_tcp(socket, &outgoing[..flight_len]).await.is_err() {
        return;
    }
    let _ = socket.flush().await;

    // 3. Read records until we receive & verify the client's encrypted Finished record.
    loop {
        let Some(rec_len) = read_one_tls_record(socket, incoming, &mut in_used).await else {
            return;
        };
        let rec_type = incoming[0];
        if rec_type == 0x14 {
            // Skip middlebox ChangeCipherSpec record.
            discard_front(incoming, &mut in_used, rec_len);
            continue;
        }
        if !session.verify_client_finished(&mut incoming[..rec_len]) {
            return;
        }
        discard_front(incoming, &mut in_used, rec_len);
        break;
    }

    // 4. Decrypt client ApplicationData records until we have a full HTTP/1.1 request.
    let mut app_used = 0_usize;
    loop {
        if let Some(needed) = crate::net::parsed_request_total_len(&req_buf[..app_used])
            && app_used >= needed
        {
            break;
        }
        if app_used >= req_buf.len() {
            break;
        }
        let Some(rec_len) = read_one_tls_record(socket, incoming, &mut in_used).await else {
            return;
        };
        if incoming[0] == 0x14 {
            discard_front(incoming, &mut in_used, rec_len);
            continue;
        }
        let Some((inner_type, plain)) =
            session.client_app.decrypt_record_in_place(&mut incoming[..rec_len])
        else {
            return;
        };
        match inner_type {
            0x17 => {
                let avail = req_buf.len().saturating_sub(app_used);
                let take = plain.len().min(avail);
                req_buf[app_used..app_used + take].copy_from_slice(&plain[..take]);
                app_used += take;
            }
            0x15 => return, // Client alert / close_notify
            _ => {}
        }
        discard_front(incoming, &mut in_used, rec_len);
    }

    // 5. Dispatch HTTP request and stream encrypted response chunks.
    let mut sender = TlsReplySender {
        socket,
        cipher: &mut session.server_app,
        outgoing,
    };
    crate::net::dispatch_http_bytes(&mut sender, ap_mode, req_buf, app_used).await;

    // 6. Send encrypted close_notify alert ([0x01, 0x00], inner type 0x15).
    if let Some(n) = session
        .server_app
        .encrypt_record(0x15, &[0x01, 0x00], outgoing)
    {
        let _ = write_all_tcp(socket, &outgoing[..n]).await;
    }
}

async fn read_one_tls_record(
    socket: &mut TcpSocket<'_>,
    buf: &mut [u8; 4096],
    used: &mut usize,
) -> Option<usize> {
    loop {
        if *used >= 5 {
            let body_len = usize::from(u16::from_be_bytes([buf[3], buf[4]]));
            let total = 5_usize.checked_add(body_len)?;
            if total > buf.len() {
                return None;
            }
            if *used >= total {
                return Some(total);
            }
        }
        if *used >= buf.len() {
            return None;
        }
        match socket.read(&mut buf[*used..]).await {
            Ok(0) | Err(_) => return None,
            Ok(n) => *used += n,
        }
    }
}

fn discard_front(buf: &mut [u8], used: &mut usize, count: usize) {
    let clamped = count.min(*used);
    buf.copy_within(clamped..*used, 0);
    *used -= clamped;
}

pub struct TlsReplySender<'a, 's> {
    socket: &'a mut TcpSocket<'s>,
    cipher: &'a mut TrafficCipher,
    outgoing: &'a mut [u8; 4096],
}

impl TlsReplySender<'_, '_> {
    pub async fn write_all_plain(&mut self, mut data: &[u8]) -> Result<(), ()> {
        while !data.is_empty() {
            let chunk = data.len().min(1024);
            let n = self
                .cipher
                .encrypt_record(0x17, &data[..chunk], self.outgoing)
                .ok_or(())?;
            write_all_tcp(self.socket, &self.outgoing[..n]).await?;
            data = &data[chunk..];
        }
        Ok(())
    }

    pub async fn flush(&mut self) {
        let _ = self.socket.flush().await;
    }
}

async fn write_all_tcp(socket: &mut TcpSocket<'_>, mut data: &[u8]) -> Result<(), ()> {
    while !data.is_empty() {
        let n = socket.write(data).await.map_err(|_| ())?;
        if n == 0 {
            return Err(());
        }
        data = &data[n..];
    }
    Ok(())
}
