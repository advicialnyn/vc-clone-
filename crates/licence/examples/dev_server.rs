//! Tries the licence switch without the real server. It signs with the public development key, which only builds
//! with `licence-dev` accept.

use axum::extract::State as Shared;
use axum::http::StatusCode;
use axum::routing::{get, post};
use axum::{Json, Router};
use mimvox_licence::cloud::{Balance, Pack, Prices, Proof};
use mimvox_licence::{Licence, Receipt, State, dev_signing_key, open, seal};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

type Active = Arc<Mutex<Option<String>>>;
type Refusal = (StatusCode, Json<Value>);
type Reply = Result<String, Refusal>;

const ANOTHER_COMPUTER: &str = "ffffffffffffffffffffffffffffffff";
const PORT: u16 = 8799;

fn licence() -> Licence {
    Licence {
        v: 1,
        id: "00000000-0000-4000-8000-000000427193".into(),
        number: 427193,
        name: "Test Buyer".into(),
        issued: "2026-12-16".into(),
    }
}

fn refused(error: &str) -> Refusal {
    (StatusCode::BAD_REQUEST, Json(json!({ "error": error })))
}

async fn check(Shared(active): Shared<Active>, Json(asked): Json<Value>) -> Reply {
    let key = dev_signing_key();
    let file = asked["licence"].as_str().unwrap_or_default();
    let licence = open::<Licence>(file, &[key.verifying_key()]).map_err(|_| refused("not_a_licence"))?;
    let device = asked["device"].as_str().ok_or_else(|| refused("bad_request"))?.to_owned();
    let take = asked["take"].as_bool().unwrap_or(false);
    let mut active = active.lock().unwrap();
    // This server forgets at its end: the first computer that asks is the one that had the licence.
    if take || active.is_none() {
        *active = Some(device.clone());
    }
    let state = if active.as_deref() == Some(device.as_str()) { State::Active } else { State::Moved };
    println!("{} take={take}: {state:?}", mimvox_licence::label(licence.number));
    Ok(seal(&Receipt { v: 1, licence: licence.id, device, state, at: "development".into() }, &key))
}

async fn prices() -> Json<Prices> {
    let pack = Pack { id: "small".into(), credits: 5_000, usd_cents: 1_000, czk_halere: 23_000 };
    Json(Prices {
        rev: 1,
        workers: vec![1, 3, 8],
        starter: 300,
        keep_days: 7,
        consent: 1,
        rows: Vec::new(),
        packs: vec![pack],
    })
}

async fn balance(Shared(active): Shared<Active>, Json(proof): Json<Proof>) -> Result<Json<Balance>, Refusal> {
    open::<Licence>(&proof.licence, &[dev_signing_key().verifying_key()]).map_err(|_| refused("not_a_licence"))?;
    if active.lock().unwrap().as_ref().is_some_and(|device| *device != proof.device) {
        return Err((StatusCode::FORBIDDEN, Json(json!({ "error": "not_active" }))));
    }
    Ok(Json(Balance { credits: 5_300 }))
}

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let Some(path) = std::env::args_os().nth(1) else {
        eprintln!("usage: dev_server LICENCE_FILE_TO_WRITE");
        std::process::exit(2);
    };
    std::fs::write(&path, seal(&licence(), &dev_signing_key()))?;
    let active = Active::default();
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", PORT)).await?;
    println!("Licence file: {}", path.display());
    println!("Start the app with MIMVOX_LICENCE_SERVER=http://127.0.0.1:{PORT}");
    println!("Press Enter here to use the licence on another computer.");
    let moved = active.clone();
    std::thread::spawn(move || {
        for _ in std::io::stdin().lines().map_while(Result::ok) {
            *moved.lock().unwrap() = Some(ANOTHER_COMPUTER.to_owned());
            println!("The licence is now used on another computer.");
        }
    });
    let router = Router::new()
        .route("/v1/check", post(check))
        .route("/v1/cloud/prices", get(prices))
        .route("/v1/cloud/balance", post(balance))
        .with_state(active);
    axum::serve(listener, router).await?;
    Ok(())
}
