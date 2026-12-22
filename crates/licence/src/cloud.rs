use serde::{Deserialize, Serialize};
use std::cmp::Reverse;

pub const V: u8 = 1;
/// Seconds a `wait` request is held open at most.
pub const WAIT_S: u64 = 50;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Proof {
    pub v: u8,
    pub licence: String,
    pub device: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Speak,
    Book,
    Dub,
    Train,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Unit {
    Chars,
    MediaSeconds,
    TrainSteps,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Prices {
    pub rev: u32,
    /// Workers per tier, slowest first.
    pub workers: [u8; 3],
    pub starter: u32,
    pub keep_days: u8,
    pub consent: u32,
    pub rows: Vec<Price>,
    pub packs: Vec<Pack>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Price {
    pub kind: Kind,
    /// A speech model's id; empty for a row that holds for every model.
    pub model: String,
    pub unit: Unit,
    /// Credits for 1,000 units, per tier.
    pub per_1000: [u32; 3],
    pub min_units: u64,
    pub max_units: u64,
    /// One worker's seconds for one unit.
    pub secs_per_unit: f32,
    pub start_s: f32,
    /// Graphics cards in each worker, per tier. Only training uses more than one.
    #[serde(default = "one_card")]
    pub cards: [u8; 3],
    /// How many times faster the work itself measured at each tier's cards than with one.
    #[serde(default = "same_speed")]
    pub speed: [f32; 3],
}

fn one_card() -> [u8; 3] {
    [1; 3]
}

fn same_speed() -> [f32; 3] {
    [1.0; 3]
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Pack {
    pub id: String,
    pub credits: u32,
    pub usd_cents: u32,
    pub czk_halere: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Offer {
    pub tier: u8,
    pub workers: u8,
    pub cards: u8,
    pub credits: u32,
    pub about_s: f32,
}

impl Prices {
    /// The row of this kind for this model, else the row of this kind with an empty model.
    pub fn row(&self, kind: Kind, model: &str) -> Option<&Price> {
        let of = |model: &str| self.rows.iter().find(|r| r.kind == kind && r.model == model);
        of(model).or_else(|| of(""))
    }

    /// One offer per tier that uses a different number of workers or cards, slowest first; empty when the job is too
    /// small, too large or has no row.
    pub fn offers(&self, kind: Kind, model: &str, parts: &[u64]) -> Vec<Offer> {
        let Some(row) = self.row(kind, model) else { return Vec::new() };
        let units = parts.iter().fold(0, |sum: u64, part| sum.saturating_add(*part));
        if units < row.min_units || units > row.max_units {
            return Vec::new();
        }
        let mut offers: Vec<Offer> = Vec::new();
        for (tier, &most) in self.workers.iter().enumerate() {
            let workers = usize::from(most).min(parts.len()) as u8;
            let cards = row.cards[tier];
            if offers.last().is_some_and(|o| (o.workers, o.cards) == (workers, cards)) {
                continue;
            }
            let groups = split(parts, workers.into());
            let heaviest: u64 = groups.iter().map(|g| g.iter().map(|&i| parts[i]).sum()).max().unwrap_or(0);
            offers.push(Offer {
                tier: tier as u8,
                workers,
                cards,
                credits: credits(row.per_1000[tier], units),
                about_s: row.start_s + heaviest as f32 * row.secs_per_unit / row.speed[tier],
            });
        }
        offers
    }
}

/// At least 1.
pub fn credits(per_1000: u32, units: u64) -> u32 {
    let credits = units.saturating_mul(per_1000.into()).div_ceil(1000);
    u32::try_from(credits).unwrap_or(u32::MAX).max(1)
}

/// Indexes of `parts` in at most `workers` groups of nearly equal sums: longest part first, each into the
/// lightest group. No empty group; indexes ascend inside a group; groups are ordered by their first index.
pub fn split(parts: &[u64], workers: usize) -> Vec<Vec<usize>> {
    let mut longest_first: Vec<usize> = (0..parts.len()).collect();
    longest_first.sort_by_key(|&i| Reverse(parts[i]));
    let mut groups = vec![(0_u64, Vec::new()); workers.min(parts.len())];
    for i in longest_first {
        if let Some((sum, group)) = groups.iter_mut().min_by_key(|(sum, _)| *sum) {
            *sum = sum.saturating_add(parts[i]);
            group.push(i);
        }
    }
    let mut groups: Vec<Vec<usize>> = groups.into_iter().map(|(_, group)| group).filter(|g| !g.is_empty()).collect();
    for group in &mut groups {
        group.sort_unstable();
    }
    groups.sort_unstable();
    groups
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Balance {
    pub credits: i64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct NewJob {
    #[serde(flatten)]
    pub proof: Proof,
    pub r#ref: String,
    pub kind: Kind,
    pub model: String,
    pub tier: u8,
    pub parts: Vec<u64>,
    pub credits: u32,
    pub rev: u32,
    pub language: String,
    pub files: Vec<FileIn>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct FileIn {
    pub name: String,
    pub bytes: u64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Created {
    pub job: String,
    pub balance: i64,
    pub uploads: Vec<Link>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Link {
    pub name: String,
    pub url: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct JobRef {
    #[serde(flatten)]
    pub proof: Proof,
    pub job: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Wait {
    #[serde(flatten)]
    pub proof: Proof,
    pub seen: Vec<Seen>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Seen {
    pub job: String,
    pub seq: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    Uploading,
    Starting,
    Making,
    Done,
    Failed,
    Cancelled,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct View {
    pub job: String,
    pub seq: u64,
    pub state: State,
    /// 0 to 1, by delivered and reported units.
    pub pct: f32,
    pub about_s: Option<f32>,
    pub results: Vec<Made>,
    pub charged: u32,
    pub returned: u32,
    pub balance: i64,
    pub error: Option<Fault>,
    /// RFC 3339; set once the job has ended.
    pub keep_until: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Made {
    pub name: String,
    pub url: String,
    pub bytes: u64,
    pub sha256: String,
    pub index: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Fault {
    pub code: String,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Work {
    pub job: String,
    pub part: u32,
    pub kind: Kind,
    /// The buyer's licence number, for the mark.
    pub number: u32,
    pub language: String,
    /// Positions in the job's parts that this worker makes.
    pub indexes: Vec<u32>,
    pub units: Vec<u64>,
    pub inputs: Vec<Link>,
    pub deadline_s: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Report {
    pub pct: f32,
    pub delivered: Vec<Delivered>,
    pub end: Option<End>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Delivered {
    pub name: String,
    pub bytes: u64,
    pub sha256: String,
    pub index: Option<u32>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "end", rename_all = "snake_case")]
pub enum End {
    Done { work_s: f32, audio_s: f32 },
    Failed { code: String, message: String },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Recipe {
    pub kind: Kind,
    /// The engine request's params, as the app would send them to its own engine.
    pub params: serde_json::Value,
    pub voices: Vec<VoiceIn>,
    /// Speak: the text's parts in order; a worker makes one WAV for each of its parts.
    #[serde(default)]
    pub texts: Vec<String>,
    /// Book: for each part, the positions in `params.chapters` it reads.
    #[serde(default)]
    pub chapters: Vec<Vec<u32>>,
    /// The media file's name among the inputs (Redub).
    #[serde(default)]
    pub media: Option<String>,
    /// Dataset parts among the inputs, in order (training).
    #[serde(default)]
    pub dataset: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct VoiceIn {
    pub id: String,
    pub file: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn prices() -> Prices {
        Prices {
            rev: 1,
            workers: [1, 3, 8],
            starter: 300,
            keep_days: 7,
            consent: 1,
            rows: vec![
                Price {
                    kind: Kind::Book,
                    model: "zonos".into(),
                    unit: Unit::Chars,
                    per_1000: [2, 4, 8],
                    min_units: 2_000,
                    max_units: 20_000_000,
                    secs_per_unit: 0.0032,
                    start_s: 120.0,
                    cards: one_card(),
                    speed: same_speed(),
                },
                Price {
                    kind: Kind::Dub,
                    model: String::new(),
                    unit: Unit::MediaSeconds,
                    per_1000: [170, 170, 170],
                    min_units: 60,
                    max_units: 14_400,
                    secs_per_unit: 1.0,
                    start_s: 120.0,
                    cards: one_card(),
                    speed: same_speed(),
                },
            ],
            packs: vec![],
        }
    }

    fn with_train_cards() -> Prices {
        let mut prices = prices();
        prices.rows.push(Price {
            kind: Kind::Train,
            model: String::new(),
            unit: Unit::TrainSteps,
            per_1000: [150, 260, 450],
            min_units: 1,
            max_units: 1_000_000,
            secs_per_unit: 1.72,
            start_s: 90.0,
            cards: [1, 2, 4],
            speed: [1.0, 1.8, 3.0],
        });
        prices
    }

    #[test]
    fn credits_round_up_and_are_never_zero() {
        assert_eq!(credits(2, 560_000), 1_120);
        assert_eq!(credits(2, 1_001), 3);
        assert_eq!(credits(2, 1), 1);
        assert_eq!(credits(170, 60), 11);
    }

    #[test]
    fn split_puts_the_longest_part_first_into_the_lightest_group() {
        assert_eq!(split(&[5, 1, 1, 1, 4], 2), vec![vec![0, 2], vec![1, 3, 4]]);
        assert_eq!(split(&[3, 3], 8), vec![vec![0], vec![1]]);
        assert_eq!(split(&[], 3), Vec::<Vec<usize>>::new());
        assert_eq!(split(&[7, 2], 1), vec![vec![0, 1]]);
    }

    #[test]
    fn a_ten_chapter_book_has_three_offers() {
        let offers = prices().offers(Kind::Book, "zonos", &[56_000; 10]);
        let seen: Vec<_> = offers.iter().map(|o| (o.tier, o.workers, o.credits, o.about_s.round())).collect();
        assert_eq!(seen, vec![(0, 1, 1_120, 1_912.0), (1, 3, 2_240, 837.0), (2, 8, 4_480, 478.0)]);
        assert!(offers.iter().all(|o| o.cards == 1));
    }

    #[test]
    fn a_training_row_with_more_cards_has_an_offer_for_each_and_is_faster_by_its_measured_speed() {
        let offers = with_train_cards().offers(Kind::Train, "rvc", &[1_920]);
        let seen: Vec<_> = offers.iter().map(|o| (o.tier, o.workers, o.cards, o.credits, o.about_s.round())).collect();
        assert_eq!(seen, vec![(0, 1, 1, 288, 3_392.0), (1, 1, 2, 500, 1_925.0), (2, 1, 4, 864, 1_191.0)]);
    }

    #[test]
    fn a_row_without_cards_reads_as_one_card_at_one_speed() {
        let p: Price = serde_json::from_str(r#"{"kind":"dub","model":"","unit":"media_seconds","per_1000":[170,170,170],"min_units":60,"max_units":14400,"secs_per_unit":1.0,"start_s":90.0}"#).unwrap();
        assert_eq!((p.cards, p.speed), ([1, 1, 1], [1.0, 1.0, 1.0]));
    }

    #[test]
    fn tiers_that_use_the_same_workers_are_offered_once_at_the_lower_price() {
        let two = prices().offers(Kind::Book, "zonos", &[56_000, 56_000]);
        assert_eq!(two.iter().map(|o| (o.tier, o.workers)).collect::<Vec<_>>(), vec![(0, 1), (1, 2)]);
        assert_eq!(prices().offers(Kind::Dub, "dots", &[600]).len(), 1);
    }

    #[test]
    fn a_job_outside_the_limits_or_without_a_row_has_no_offer() {
        assert!(prices().offers(Kind::Book, "zonos", &[1_999]).is_empty());
        assert!(prices().offers(Kind::Book, "zonos", &[20_000_001]).is_empty());
        assert!(prices().offers(Kind::Speak, "zonos", &[5_000]).is_empty());
        assert!(prices().offers(Kind::Book, "omnivoice", &[5_000]).is_empty());
    }

    #[test]
    fn the_row_of_the_model_goes_before_the_row_for_every_model() {
        let mut prices = prices();
        let every = Price { model: String::new(), ..prices.rows[0].clone() };
        prices.rows.insert(0, every);
        assert_eq!(prices.row(Kind::Book, "zonos").unwrap().model, "zonos");
        assert_eq!(prices.row(Kind::Book, "dots").unwrap().model, "");
    }

    #[test]
    fn a_recipe_with_only_what_every_kind_has_reads() {
        let text = r#"{"kind":"train","params":{"steps":5},"voices":[{"id":"v","file":"v.zip"}]}"#;
        let recipe: Recipe = serde_json::from_str(text).unwrap();
        assert_eq!((recipe.kind, &recipe.params["steps"]), (Kind::Train, &serde_json::json!(5)));
        assert_eq!(recipe.voices, vec![VoiceIn { id: "v".into(), file: "v.zip".into() }]);
        assert!(recipe.texts.is_empty() && recipe.chapters.is_empty() && recipe.dataset.is_empty());
        assert_eq!(recipe.media, None);
    }

    #[test]
    fn a_new_job_reads_as_the_design_writes_it() {
        let text = r#"{"v":1,"licence":"L","device":"d","ref":"r","kind":"book","model":"zonos","tier":2,
                   "parts":[10,20],"credits":1,"rev":3,"language":"en","files":[{"name":"recipe.json","bytes":9}]}"#;
        let job: NewJob = serde_json::from_str(text).unwrap();
        assert_eq!((job.proof.device.as_str(), job.r#ref.as_str(), job.kind, job.tier), ("d", "r", Kind::Book, 2));
        let end: End = serde_json::from_str(r#"{"end":"failed","code":"no_memory","message":"m"}"#).unwrap();
        assert_eq!(end, End::Failed { code: "no_memory".into(), message: "m".into() });
    }

    #[test]
    fn parts_whose_sum_does_not_fit_have_no_offer() {
        assert!(prices().offers(Kind::Book, "zonos", &[u64::MAX, 5_001]).is_empty());
    }

    #[test]
    fn a_job_ref_reads_and_writes_as_the_design_writes_it() {
        let text = r#"{"v":1,"licence":"L","device":"d","job":"j"}"#;
        let body: JobRef = serde_json::from_str(text).unwrap();
        let proof = Proof { v: 1, licence: "L".into(), device: "d".into() };
        assert_eq!(body, JobRef { proof, job: "j".into() });
        assert_eq!(serde_json::to_string(&body).unwrap(), text);
    }

    #[test]
    fn a_wait_reads_and_writes_as_the_design_writes_it() {
        let text = r#"{"v":1,"licence":"L","device":"d","seen":[{"job":"j","seq":4}]}"#;
        let body: Wait = serde_json::from_str(text).unwrap();
        let proof = Proof { v: 1, licence: "L".into(), device: "d".into() };
        assert_eq!(body, Wait { proof, seen: vec![Seen { job: "j".into(), seq: 4 }] });
        assert_eq!(serde_json::to_string(&body).unwrap(), text);
    }
}
