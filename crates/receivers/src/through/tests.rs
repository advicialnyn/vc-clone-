use tokio::io::{AsyncReadExt, AsyncWriteExt};

use super::*;

#[path = "../../tests/common/meeting.rs"]
mod meeting;

fn at(text: &str) -> SocketAddr {
    text.parse().unwrap()
}

async fn on_loopback() -> (UdpSocket, SocketAddr) {
    let socket = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let at = socket.local_addr().unwrap();
    (socket, at)
}

#[test]
fn only_the_other_side_with_the_code_opens_the_addresses() {
    let keys = Keys::of(&Code::random());
    let places = vec![at("192.0.2.7:4000"), at("[2001:db8::1]:5")];
    let sealed = keys.sealed(true, &[3; 16], &places);
    assert_eq!(keys.opened(true, &sealed), Some(([3; 16], places)));
    assert_eq!(keys.opened(false, &sealed), None);
    assert_eq!(Keys::of(&Code::random()).opened(true, &sealed), None);
    assert!(keys.sealed(true, &[3; 16], &[at("[2001:db8::1]:5"); 20]).len() <= MAX_SEALED);
}

#[tokio::test]
async fn a_host_comes_through_and_a_wrong_code_does_not() {
    let (meeting, _) = meeting::start().await;
    let code = Code::random();
    assert_eq!(dial(&meeting, &code).await.err(), Some(NoWay::Nobody));
    let mut waiting = Waiting::start(meeting.clone(), &code);
    assert!(matches!(waiting.next().await, News::Standing(Standing::Known)));
    let mut host = dial(&meeting, &code).await.unwrap();
    host.write_all(b"hello").await.unwrap();
    let News::Host(mut receiver) = waiting.next().await else { panic!("no host") };
    let mut heard = [0; 5];
    receiver.read_exact(&mut heard).await.unwrap();
    receiver.write_all(b"last").await.unwrap();
    drop(receiver);
    let mut last = Vec::new();
    host.read_to_end(&mut last).await.unwrap();
    assert_eq!((&heard, &last[..]), (b"hello", &b"last"[..]));
    assert_eq!(dial(&meeting, &Code::random()).await.err(), Some(NoWay::Nobody));
}

#[tokio::test]
async fn what_the_meeting_point_makes_up_or_repeats_starts_nothing() {
    let (server, server_at) = on_loopback().await;
    let keys = Keys::of(&Code::random());
    let peer = |attempt: Attempt, by: &Keys, host: bool| {
        let mut told = meet::packet(6);
        meet::put(&mut told, at("127.0.0.1:9"));
        [told, by.sealed(host, &attempt, &[])].concat()
    };
    let told = [
        [meet::packet(3), vec![1; 16]].concat(),
        peer([1; 16], &Keys::of(&Code::random()), true),
        peer([2; 16], &keys, false),
        peer([3; 16], &keys, true),
        b"nonsense".to_vec(),
        meet::packet(6),
        peer([4; 16], &keys, true),
    ];
    let answers = async {
        let mut bytes = [0; 512];
        let (_, from) = server.recv_from(&mut bytes).await.unwrap();
        for told in &told {
            server.send_to(told, from).await.unwrap();
        }
    };
    let (socket, _) = on_loopback().await;
    let servers = [server_at];
    let waited = waited(&socket, &servers, &keys, Vec::new, |met| met.attempt != [3; 16], |_| {});
    let (met, ()) = tokio::join!(waited, answers);
    assert_eq!(met.unwrap().attempt, [4; 16]);
}

#[tokio::test]
async fn a_stranger_who_saw_the_packets_is_not_taken_for_the_other_side() {
    let (keys, wrong) = (Keys::of(&Code::random()), Keys::of(&Code::random()));
    let ((socket, own), (stranger, from), (host, host_at)) =
        (on_loopback().await, on_loopback().await, on_loopback().await);
    let attempt = [5; 16];
    // Its own packets sent back, those of another attempt, those of another code, and a QUIC packet from elsewhere.
    for bytes in [
        keys.punch(GO, false, &attempt),
        keys.punch(GO, true, &[6; 16]),
        wrong.punch(GO, true, &attempt),
        vec![0xc0; 1200],
    ] {
        stranger.send_to(&bytes, own).await.unwrap();
    }
    host.send_to(&keys.punch(GO, true, &attempt), own).await.unwrap();
    let signs = Signs::of(&keys, false, &attempt);
    let place = punch(&socket, &signs, Met { attempt, at: host_at, places: Vec::new() }).await.unwrap();
    assert!(place == host_at && place != from);
}

#[tokio::test]
async fn an_address_of_the_meeting_point_that_is_silent_does_not_hide_the_other() {
    let (_silent, silent) = on_loopback().await;
    let (meeting, _) = meeting::start().await;
    let keys = Keys::of(&Code::random());
    let (socket, _) = on_loopback().await;
    let found = find(&socket, &[silent, meeting.parse().unwrap()], &keys, b"").await;
    assert_eq!(found.err(), Some(NoWay::Nobody));
}

#[tokio::test]
async fn a_meeting_point_that_is_not_there_is_said() {
    let mut waiting = Waiting::start("no port".into(), &Code::random());
    assert!(matches!(waiting.next().await, News::Standing(Standing::NoAnswer)));
    assert_eq!(dial("no port", &Code::random()).await.err(), Some(NoWay::NoMeeting));
}
