use std::cell::Cell;
use std::collections::HashSet;

use super::*;
use crate::address::Code;
use crate::through::GO;

fn at(text: &str) -> SocketAddr {
    text.parse().unwrap()
}

async fn on_loopback() -> (UdpSocket, SocketAddr) {
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let at = socket.local_addr().unwrap();
    (socket, at)
}

#[test]
fn ports_near_those_seen_come_first_and_none_comes_twice() {
    let ports = guesses(&[40_000, 40_010]);
    assert!(ports[..NEAR_PACKETS].iter().all(|port| (38_500..=41_510).contains(port)));
    assert!(ports[NEAR_PACKETS..].iter().any(|port| !(38_500..=41_510).contains(port)));
    assert_eq!((ports.len(), ports.iter().collect::<HashSet<_>>().len()), (PACKETS, PACKETS));
    for seen in [[1, 1], [u16::MAX, 1], [u16::MAX, u16::MAX]] {
        let ports = guesses(&seen);
        assert!(ports.len() == PACKETS && ports.iter().all(|port| *port >= FIRST_PORT), "{seen:?}");
    }
    assert_ne!(guesses(&[40_000]), guesses(&[40_000]));
    assert_eq!(guesses(&[]), [0; 0]);
}

/// A meeting point at two ports that adds so much to the port it sees at each of them; none: no answer there.
async fn sees(adds: [Option<u16>; 2]) -> Vec<SocketAddr> {
    let (first, second, own) = loop {
        let (first, own) = on_loopback().await;
        if let Ok(second) = UdpSocket::bind((own.ip(), own.port().saturating_add(1))).await {
            break (first, second, own);
        }
    };
    let answers = async |socket: UdpSocket, add: Option<u16>| {
        let mut bytes = [0; 512];
        loop {
            let Ok((_, from)) = socket.recv_from(&mut bytes).await else { continue };
            let Some(add) = add else { continue };
            let mut told = [&super::super::meet::packet(3)[..], &[7; 16]].concat();
            super::super::meet::put(&mut told, SocketAddr::new(at("192.0.2.1:0").ip(), from.port() ^ add));
            socket.send_to(&told, from).await.unwrap();
        }
    };
    let servers = [at("[::1]:9"), own];
    tokio::select! {
        seen = look(&servers) => seen,
        () = answers(first, adds[0]) => unreachable!(),
        () = answers(second, adds[1]) => unreachable!(),
    }
}

#[tokio::test]
async fn a_network_is_strict_when_its_port_changes_with_the_destination() {
    assert_eq!(sees([Some(0), Some(0)]).await, []);
    assert_eq!(sees([Some(0), Some(1)]).await.len(), 2 * LOOKS);
    assert_eq!(look(&[at("[::1]:9")]).await, []);
}

#[tokio::test]
async fn without_the_second_port_a_network_is_not_called_strict() {
    assert_eq!(sees([Some(0), None]).await, []);
}

#[tokio::test]
async fn two_sockets_of_many_meet_and_the_others_are_closed() {
    for strict_is_host in [true, false] {
        let keys = Keys::of(&Code::random());
        let [host, receiver] = [true, false].map(|host| Signs::of(&keys, host, &[5; 16]));
        let (strict, one) = if strict_is_host { (&host, &receiver) } else { (&receiver, &host) };
        let ((socket, own), (unused, _)) = (on_loopback().await, on_loopback().await);
        // Somebody who only saw the packets, and one with another code, answer first.
        let (stranger, _) = on_loopback().await;
        for bytes in [strict.their_go.clone(), Keys::of(&Code::random()).punch(GO, true, &[5; 16]), vec![0xc0; 1200]] {
            stranger.send_to(&bytes, own).await.unwrap();
        }
        let seen = [own];
        let (many, single) = tokio::join!(tried(unused, strict, &seen, own, &[]), tried(socket, one, &[], own, &seen));
        let ((many, to), (single, from)) = (many.unwrap().unwrap(), single.unwrap().unwrap());
        assert_eq!((to, many.local_addr().unwrap().port()), (own, from.port()));
        assert_eq!(single.local_addr().unwrap(), own);
        assert_eq!(OPENED.available_permits(), 1);
    }
}

#[tokio::test(start_paused = true)]
async fn it_gives_up_after_so_many_packets_and_seconds() {
    let signs = Signs::of(&Keys::of(&Code::random()), true, &[5; 16]);
    let ((socket, _), (_silent, silent)) = (on_loopback().await, on_loopback().await);
    let (sent, began) = (Cell::new(0), Instant::now());
    let knocks = std::iter::repeat_with(|| {
        sent.set(sent.get() + 1);
        (0, silent)
    });
    assert_eq!(knock(&[socket], &signs, knocks).await, None);
    assert_eq!(sent.get(), PACKETS);
    assert!((LIMIT..LIMIT + Duration::from_millis(50)).contains(&began.elapsed()));
}

#[tokio::test]
async fn two_strict_networks_and_two_others_are_not_tried() {
    let signs = Signs::of(&Keys::of(&Code::random()), true, &[5; 16]);
    let seen = [at("192.0.2.1:4000")];
    for places in [&seen[..], &[]] {
        assert!(tried(on_loopback().await.0, &signs, places, seen[0], places).await.is_none());
    }
}

#[tokio::test]
async fn only_the_address_that_both_the_meeting_point_and_the_other_side_name_is_knocked_at() {
    let signs = Signs::of(&Keys::of(&Code::random()), true, &[5; 16]);
    let (victim, own) = on_loopback().await;
    let theirs = [SocketAddr::new(at("192.0.2.1:0").ip(), own.port())];
    let tried = tried(on_loopback().await.0, &signs, &[], own, &theirs);
    assert!(timeout(Duration::from_millis(300), tried).await.is_err());
    assert_eq!(victim.try_recv(&mut [0; 1]).unwrap_err().kind(), std::io::ErrorKind::WouldBlock);
}
