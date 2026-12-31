//! Twenty days of a machine with two GPUs, always the same, with every state that the page on
//! usage draws. The marketplaces and what they say are made up.

use std::sync::Arc;
use std::time::Duration;

use hostmux::adapter::{Options, Scope};
use hostmux::coordinator::book::Kind;
use hostmux::coordinator::{Caller, HoldRequest};
use hostmux::engine::Step;
use hostmux::names::{Class, Marketplace};
use hostmux::recipe::{At, Choices, Kit, ReadsEarnings, ReadsKey, Recipe, Setting, list};
use hostmux::usage::Day;
use hostmux::usage::earnings::{Earned, Earnings, NoStatement, Payout, Source, Statement};
use hostmux::usage::money::Amount;

use crate::scene::Scene;
use crate::world::name;

/// The first two have a hue of their own. The last pays in a token.
const LIST: &str = "\
format: 1
marketplaces:
  - { name: cdaq, title: Alpha, state: ready, ends_at: its console }
  - { name: watched-1, title: Beta, state: ready, ends_at: its console }
  - { name: watched-2, title: Gamma, state: ready, ends_at: its console }
  - { name: watched-3, title: Delta, state: ready, ends_at: its console }
";

/// A marketplace whose earnings this build can read.
struct Reads(&'static str);

impl Recipe for Reads {
    fn marketplace(&self) -> Option<&str> {
        Some(self.0)
    }

    fn steps(&self, _: &Choices, _: At<'_>) -> Vec<Step> {
        Vec::new()
    }

    fn can_be_watched(&self, _: &Options, _: ReadsKey<'_>) -> Option<Result<(), String>> {
        Some(Ok(()))
    }

    fn setting(&self, _: &Choices, _: At<'_>) -> Option<Setting> {
        None
    }

    fn earnings(&self) -> Option<ReadsEarnings> {
        Some(ReadsEarnings {
            says: "It is asked once an hour.",
            key: "The key needs a permission.",
            pays: "It pays on Mondays.",
        })
    }
}

pub fn kit() -> Kit {
    let all = ["watched-1", "watched-2", "watched-3"];
    let all = all.map(|name| Box::new(Reads(name)) as Box<dyn Recipe>);
    let list = list::read(LIST).expect("the list");
    Kit::new(list, |_| true, all.into())
}

/// A marketplace that says that the same was earned on each day, and more on each third one.
pub struct Says {
    pub marketplace: Marketplace,
    pub source: Source,
    pub unit: &'static str,
    pub a_day: &'static str,
    pub balance: Option<&'static str>,
    pub payouts: Option<Vec<(&'static str, &'static str, &'static str)>>,
}

pub fn amount(text: &str) -> Amount {
    Amount::try_from(text.to_owned()).expect("an amount")
}

impl Earnings for Says {
    fn marketplace(&self) -> &Marketplace {
        &self.marketplace
    }

    fn is_reported(&self) -> bool {
        self.source == Source::Reported
    }

    fn read(&self, first: Day, last: Day) -> Result<Statement, NoStatement> {
        // Nothing is known of before the machine was there.
        let begins = Day::try_from("2026-01-01".to_owned()).expect("a day");
        let days = first.max(begins).number()..=last.number();
        let days = days.map(|number| {
            let times = if number % 3 == 0 { 3 } else { 1 };
            let earned = Earned {
                amount: std::iter::repeat_n(amount(self.a_day), times).sum(),
                source: self.source,
                gpu: None,
                storage: None,
                bandwidth: None,
            };
            (Day::from_number(number), earned)
        });
        let payouts = self.payouts.as_ref().map(|all| {
            let all = all.iter().map(|(day, sum, state)| Payout {
                day: Day::try_from((*day).to_owned()).expect("a day"),
                amount: amount(sum),
                state: (*state).to_owned(),
            });
            all.collect()
        });
        Ok(Statement {
            unit: self.unit.to_owned(),
            net_of: None,
            days: days.collect(),
            balance: self.balance.map(amount),
            payouts,
        })
    }
}

/// One that reports in dollars and lists no payout, one of which hostmux makes an estimate and
/// that lists some, and one that pays in a token.
pub fn readers() -> Vec<Arc<dyn Earnings>> {
    vec![
        Arc::new(Says {
            marketplace: name("watched-1"),
            source: Source::Reported,
            unit: "USD",
            a_day: "2.4",
            balance: Some("61.25"),
            payouts: None,
        }),
        Arc::new(Says {
            marketplace: name("watched-2"),
            source: Source::Estimated,
            unit: "USD",
            a_day: "1.1",
            balance: Some("8.5"),
            payouts: Some(vec![
                ("2026-01-12", "20", "paid"),
                ("2026-01-19", "12.5", "pending"),
            ]),
        }),
        Arc::new(Says {
            marketplace: name("watched-3"),
            source: Source::Reported,
            unit: "TOK",
            a_day: "7",
            balance: None,
            payouts: Some(Vec::new()),
        }),
    ]
}

/// The scene in the evening of 20 January 2026.
pub fn scene() -> Scene {
    let mut scene = Scene::with_markets(2, &[Scope::Gpu; 3], readers());
    let hour = |scene: &Scene| {
        scene.world.clock.advance(Duration::from_secs(3600));
        scene.coordinator.tick();
    };
    // Who has each GPU, and for how many hours yet.
    let mut on: [(Option<usize>, u64, String); 2] = Default::default();
    let mut turn = 0_u64;
    for at in 0..19 * 24 + 12 {
        for (gpu, state) in on.iter_mut().enumerate() {
            let (who, left, id) = state;
            if *left > 0 {
                *left -= 1;
                continue;
            }
            match who.take() {
                Some(0) => scene.release(id),
                Some(market) => scene.world.markets[market - 1].finish(&scene.world.gpu(gpu)),
                None => {}
            }
            scene.coordinator.tick();
            turn = turn * 5 % 97 + 7;
            // At first only one marketplace sends anybody.
            let next = match (turn % 7, at) {
                (0 | 1, _) => None,
                (_, ..100) => Some(1),
                (2 | 3, _) => Some(0),
                (6, _) => Some(2 + (turn % 2) as usize),
                _ => Some(1),
            };
            *left = 1 + turn % 23;
            match next {
                Some(0) => *id = scene.take(&format!("at-{at}-{gpu}"), &[gpu]),
                Some(market) => {
                    let gpu = scene.world.gpu(gpu);
                    scene.world.markets[market - 1].rent(&gpu, Class::OnDemand);
                    scene.coordinator.tick();
                }
                None => {}
            }
            *who = next;
        }
        match at {
            // The machine is off for a while.
            200 => scene.restart(Duration::from_secs(7 * 3600)),
            _ => hour(&scene),
        }
    }
    let kept = HoldRequest {
        kind: Kind::Standing,
        marketplace: Some(name("cdaq")),
        ..scene.world.request("kept", &[0])
    };
    // Only if nobody is on it now.
    let _ = scene.coordinator.create_hold(&Caller::Host, &kept);
    scene.usage.look_at_earnings();
    scene
}
