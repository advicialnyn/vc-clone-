//! As much of the meeting point as the tests need; the real one is a program of its own.

use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};

use tokio::net::UdpSocket;
use tokio::task::JoinHandle;

fn told(kind: u8, parts: &[&[u8]]) -> Vec<u8> {
    [&[1, b'm', b'v', b'x', kind], parts.concat().as_slice()].concat()
}

fn place(at: SocketAddr) -> Vec<u8> {
    let IpAddr::V4(ip) = at.ip() else { panic!("the tests use IPv4") };
    [&ip.to_ipv6_mapped().octets()[..], &at.port().to_be_bytes()].concat()
}

async fn answer_beside(socket: UdpSocket) {
    let mut bytes = [0; 512];
    loop {
        let Ok((_, from)) = socket.recv_from(&mut bytes).await else { continue };
        socket.send_to(&told(3, &[&[0; 16], &place(from)]), from).await.unwrap();
    }
}

/// Its `host:port`, and the task it ends with.
pub async fn start() -> (String, JoinHandle<()>) {
    let (socket, beside) = loop {
        let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
        let next = socket.local_addr().unwrap().port().saturating_add(1);
        if let Ok(beside) = UdpSocket::bind(("127.0.0.1", next)).await {
            break (socket, beside);
        }
    };
    let at = socket.local_addr().unwrap().to_string();
    let answers = async move {
        let mut rooms: HashMap<Vec<u8>, (SocketAddr, Vec<u8>)> = HashMap::new();
        let mut bytes = [0; 512];
        loop {
            // Windows gives the "port unreachable" of an earlier answer as an error here.
            let Ok((len, from)) = socket.recv_from(&mut bytes).await else { continue };
            assert_eq!(len, 256);
            let (kind, room, cookie) = (bytes[4], bytes[5..21].to_vec(), &bytes[21..37]);
            let sealed = bytes[38..38 + usize::from(bytes[37])].to_vec();
            let mut own = [7; 16];
            own[..2].copy_from_slice(&from.port().to_be_bytes());
            let answers = match (kind, rooms.get(&room)) {
                _ if cookie != own => vec![(from, told(3, &[&own, &place(from)]))],
                (1, _) => {
                    rooms.insert(room, (from, sealed));
                    vec![(from, told(4, &[]))]
                }
                (2, None) => vec![(from, told(5, &[]))],
                (2, Some((waits, theirs))) => {
                    vec![(*waits, told(6, &[&place(from), &sealed])), (from, told(6, &[&place(*waits), theirs]))]
                }
                other => panic!("{other:?}"),
            };
            for (to, answer) in answers {
                socket.send_to(&answer, to).await.unwrap();
            }
        }
    };
    let task = tokio::spawn(async move {
        tokio::select! {
            () = answers => {}
            () = answer_beside(beside) => {}
        }
    });
    (at, task)
}
