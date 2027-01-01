//! Where a contact is, and what the clock says there. Nothing here calls Parlo.

use jiff::Timestamp;
use jiff::tz::TimeZone;

/// The beginnings of phone numbers, and the zone of each.
const NUMBERS: &str = include_str!("numbers.txt");

const MINUTE: i64 = 60_000;

/// How sure the zone of a contact is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sure {
    /// The user said so.
    Said,
    /// From the number, which tells where the line is from.
    Guessed,
    /// The same, where a small part of that place has another time.
    Mostly,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Place {
    pub zone: TimeZone,
    /// Such as `America/Sao_Paulo`.
    pub name: String,
    pub sure: Sure,
}

impl Place {
    /// Where the contact of a chat is: what the user `said`, else what the
    /// number tells. None when neither says anything.
    pub fn of(said: &str, chat: &str) -> Option<Self> {
        let (name, sure) = match said {
            "" => by_number(chat.strip_suffix("@s.whatsapp.net")?)?,
            said => (said, Sure::Said),
        };
        Some(Self {
            zone: TimeZone::get(name).ok()?,
            name: name.to_owned(),
            sure,
        })
    }

    /// `America/Sao_Paulo` is Sao Paulo.
    pub fn city(&self) -> String {
        let city = self.name.rsplit('/').next().unwrap_or_default();
        city.replace('_', " ")
    }

    /// What the clock there says: `03:12`.
    pub fn time(&self, now: Timestamp) -> String {
        now.to_zoned_datetime(self.zone.clone())
            .strftime("%H:%M")
            .to_string()
    }

    /// Whether it is night there. The first hour belongs to the night and the
    /// last one does not, and a night may go over midnight.
    pub fn is_night(&self, from: i8, until: i8, now: Timestamp) -> bool {
        let hour = now.to_zoned_datetime(self.zone.clone()).hour();
        if from <= until {
            (from..until).contains(&hour)
        } else {
            hour >= from || hour < until
        }
    }
}

/// Minutes the clock `there` is ahead of the one at `home`.
pub fn ahead(there: &TimeZone, home: &TimeZone, now: Timestamp) -> i32 {
    (there.to_offset(now).seconds() - home.to_offset(now).seconds()) / 60
}

/// The zone of the longest beginning that fits the number.
fn by_number(number: &str) -> Option<(&'static str, Sure)> {
    numbers()
        .filter(|(_, begins, _)| number.starts_with(begins))
        .max_by_key(|(_, begins, _)| begins.len())
        .map(|(zone, _, sure)| (zone, sure))
}

fn numbers() -> impl Iterator<Item = (&'static str, &'static str, Sure)> {
    let lines = NUMBERS.lines().filter(|line| !line.starts_with('#'));
    let places = lines.filter_map(|line| line.split_once(' '));
    places.flat_map(|(zone, begins)| {
        begins.split(' ').map(move |begins| {
            let mostly = begins.strip_prefix('~');
            let sure = mostly.map_or(Sure::Guessed, |_| Sure::Mostly);
            (zone, mostly.unwrap_or(begins), sure)
        })
    })
}

/// Where a zone has the name of a place. The others are no answer to where
/// somebody is: `Etc/GMT-3` is three hours *ahead* of UTC, and `EST5EDT` and
/// `US/Eastern` are other names of a city's.
const REGIONS: [&str; 10] = [
    "Africa",
    "America",
    "Antarctica",
    "Arctic",
    "Asia",
    "Atlantic",
    "Australia",
    "Europe",
    "Indian",
    "Pacific",
];

/// The zones with this city or name in them, in order.
pub fn search(text: &str) -> Vec<String> {
    let text = plain(text.trim());
    if text.is_empty() {
        return Vec::new();
    }
    let names = jiff::tz::db().available().map(|name| name.to_string());
    names
        .filter(|name| {
            let region = name.split_once('/').map_or("", |(region, _)| region);
            REGIONS.contains(&region) && plain(name).contains(&text)
        })
        .collect()
}

/// Small letters without accents, as the names are written: `São Paulo` finds
/// `America/Sao_Paulo`.
fn plain(text: &str) -> String {
    let letters = text.chars().flat_map(char::to_lowercase);
    letters
        .map(|letter| match letter {
            '_' => ' ',
            'á' | 'à' | 'â' | 'ã' | 'ä' | 'å' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ó' | 'ò' | 'ô' | 'õ' | 'ö' | 'ø' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            'ñ' => 'n',
            letter => letter,
        })
        .collect()
}

/// When to look at the clocks again, in Unix milliseconds: at the next half
/// hour. All changes to and from daylight saving time fall on one.
pub fn next_look(now: i64) -> i64 {
    (now.div_euclid(30 * MINUTE) + 1) * 30 * MINUTE
}

/// The midnight that ends the user's day, in Unix milliseconds.
pub fn end_of_day(now: Timestamp, home: &TimeZone) -> Result<i64, jiff::Error> {
    let tomorrow = now.to_zoned_datetime(home.clone()).tomorrow()?;
    Ok(tomorrow.start_of_day()?.timestamp().as_millisecond())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(moment: &str) -> Timestamp {
        moment.parse().unwrap()
    }

    fn guess(number: &str) -> Option<(String, Sure)> {
        let place = Place::of("", &format!("{number}@s.whatsapp.net"))?;
        Some((place.name, place.sure))
    }

    fn said(zone: &str) -> Place {
        Place::of(zone, "").unwrap()
    }

    #[test]
    fn contacts_of_three_countries_and_two_zones_of_brazil_have_their_time() {
        let now = at("2026-01-15T15:30:00Z");
        let time = |number: &str| {
            let chat = format!("{number}@s.whatsapp.net");
            Place::of("", &chat).unwrap().time(now)
        };
        assert_eq!(time("5511987654321"), "12:30");
        assert_eq!(time("5592987654321"), "11:30");
        assert_eq!(time("351912345678"), "15:30");
        assert_eq!(time("819012345678"), "00:30");
        assert_eq!(time("12125550123"), "10:30");
    }

    #[test]
    fn a_number_gives_a_guess_and_never_one_zone_of_several() {
        let guessed = |zone: &str| Some((zone.to_owned(), Sure::Guessed));
        let mostly = |zone: &str| Some((zone.to_owned(), Sure::Mostly));
        assert_eq!(guess("5568987654321"), guessed("America/Rio_Branco"));
        assert_eq!(guess("5597987654321"), mostly("America/Manaus"));
        assert_eq!(guess("351912345678"), mostly("Europe/Lisbon"));
        assert_eq!(guess("14165550123"), guessed("America/Toronto"));
        assert_eq!(guess("77012345678"), guessed("Asia/Almaty"));
        // A code that is in no list, a split one, Russia, Mexico, Australia.
        let several = ["5510987654321", "18505550123", "79161234567"];
        for number in several.iter().chain(&["5219981234567", "61412345678"]) {
            assert_eq!(guess(number), None, "{number}");
        }
    }

    #[test]
    fn a_chat_without_a_number_has_no_guess_but_takes_what_the_user_said() {
        for chat in [
            "5511987654321@lid",
            "5511987654321@g.us",
            "ana@s.whatsapp.net",
            "",
        ] {
            assert_eq!(Place::of("", chat), None, "{chat}");
        }
        let place = Place::of("Asia/Tokyo", "5511987654321@lid").unwrap();
        assert_eq!((place.city().as_str(), place.sure), ("Tokyo", Sure::Said));
        let moved = Place::of("Europe/Lisbon", "5511987654321@s.whatsapp.net").unwrap();
        assert_eq!(moved.name, "Europe/Lisbon");
        assert_eq!(Place::of("Atlantis/Centre", "5511987654321@lid"), None);
    }

    #[test]
    fn every_brazilian_area_code_has_a_zone() {
        // Those that were never given out.
        let none = [
            20, 23, 25, 26, 29, 30, 36, 39, 40, 50, 52, 56, 57, 58, 59, 60, 70, 72, 76, 78, 80, 90,
        ];
        for code in 11..100 {
            let found = guess(&format!("55{code}987654321"));
            assert_eq!(found.is_none(), none.contains(&code), "{code}");
        }
    }

    /// Area codes of the same places, one line of them each.
    const OVERLAYS: &str = "201 551/202 771/203 475/204 431 584/205 659/208 986/209 350/210 726
212 332 646/718 347 465 917 929/213 323 738/214 469 945 972/215 267 445/217 447/220 740/223 717
224 847/226 382 519 548/227 240 301/234 330/235 573/236 250 257 604 672 778/248 947/249 683 705
256 938/263 438 514/270 364/272 570/274 920/279 916/281 346 621 713 832/283 513/289 365 742 905
303 720 983/304 681/305 645 786/306 474 639/309 861/310 424/312 773 872/313 679/314 557/315 680
317 463/318 457/321 407 689/324 904/326 937/327 870/329 845/331 630/334 483/336 743/339 781
341 510/343 613 753/351 978/353 608/354 450 579/357 559/360 564/363 516/367 418 581
368 403 587 780 825/369 707/380 614/385 801/402 531/404 470 678 770/405 572/408 669/410 443 667
412 724 878/415 628/416 437 647 942/419 567/423 729/428 506/430 903/436 440/442 760/448 850
458 541/464 708/468 819 873/471 662/472 910/484 610 835/503 971/507 924/508 774/512 737/518 838
530 837/534 715/539 918/540 826/561 728/571 703/582 814/601 769/609 640/615 629/617 857/618 730
619 858/624 716/631 934/656 813/657 714/658 876/682 817/686 804/702 725/704 980/706 762/709 879
732 848/747 818/748 970/840 909/754 954/757 948/779 815/782 902/787 939/803 839/805 820
809 829 849/812 930/816 975/821 864/843 854/860 959/862 973/919 984";

    #[test]
    fn area_codes_of_the_same_places_have_the_same_zone() {
        let zone = |code: &str| guess(&format!("1{code}5550123")).map(|(zone, _)| zone);
        for codes in OVERLAYS.split(['/', '\n']) {
            let zones: Vec<_> = codes.split(' ').map(zone).collect();
            assert!(
                zones.iter().all(|one| *one == zones[0]),
                "{codes}: {zones:?}"
            );
        }
    }

    #[test]
    fn the_table_names_zones_there_are_and_each_beginning_once() {
        let mut seen = std::collections::BTreeSet::new();
        for (zone, begins, _) in numbers() {
            assert!(TimeZone::get(zone).is_ok(), "{zone}");
            assert!(begins.bytes().all(|b| b.is_ascii_digit()), "{begins}");
            assert!(seen.insert(begins), "{begins} comes twice");
        }
        assert!(seen.len() > 500);
    }

    #[test]
    fn the_night_has_its_first_minute_and_not_its_last() {
        // Three hours behind UTC all year.
        let there = said("America/Sao_Paulo");
        let night = |time: &str| there.is_night(22, 7, at(&format!("2026-05-{time}Z")));
        assert!(!night("11T00:59:59.999"));
        assert!(night("11T01:00:00"));
        assert!(night("11T02:59:59.999"));
        assert!(night("11T03:00:00"));
        assert!(night("11T09:59:59.999"));
        assert!(!night("11T10:00:00"));
        assert!(!night("11T15:00:00"));
    }

    #[test]
    fn a_night_may_begin_after_midnight_last_all_day_or_not_be() {
        let there = said("UTC");
        let night = |from, until, hour: i8| {
            there.is_night(from, until, at(&format!("2026-05-11T{hour:02}:30:00Z")))
        };
        let hours = |from, until| (0..24).filter(move |hour| night(from, until, *hour));
        assert_eq!(hours(1, 6).collect::<Vec<_>>(), [1, 2, 3, 4, 5]);
        assert_eq!(hours(22, 24).collect::<Vec<_>>(), [22, 23]);
        assert_eq!(hours(22, 0).collect::<Vec<_>>(), [22, 23]);
        assert_eq!(hours(0, 24).count(), 24);
        assert_eq!(hours(7, 7).count(), 0);
    }

    #[test]
    fn both_changes_of_daylight_saving_time_move_the_difference_and_the_night() {
        let home = TimeZone::get("America/Sao_Paulo").unwrap();
        let there = said("America/New_York");
        let ahead = |moment: &str| ahead(&there.zone, &home, at(moment));
        // To daylight saving time, and back.
        assert_eq!(ahead("2026-03-08T06:59:59Z"), -120);
        assert_eq!(ahead("2026-03-08T07:00:00Z"), -60);
        assert_eq!(ahead("2026-11-01T05:59:59Z"), -60);
        assert_eq!(ahead("2026-11-01T06:00:00Z"), -120);
        // The same hour of UTC on the day before and on the day itself.
        let night = |moment: &str| there.is_night(22, 7, at(moment));
        assert!(night("2026-03-07T11:30:00Z"));
        assert!(!night("2026-03-08T11:30:00Z"));
        assert!(!night("2026-10-31T11:30:00Z"));
        assert!(night("2026-11-01T11:30:00Z"));
    }

    #[test]
    fn a_difference_may_have_minutes_and_go_over_the_date() {
        let now = at("2026-05-11T12:00:00Z");
        let home = TimeZone::get("America/Sao_Paulo").unwrap();
        let ahead = |there: &str| ahead(&said(there).zone, &home, now);
        assert_eq!(ahead("Asia/Kathmandu"), 8 * 60 + 45);
        assert_eq!(ahead("Pacific/Kiritimati"), 17 * 60);
        assert_eq!(ahead("America/Bahia"), 0);
    }

    /// What [`next_look`] rests on. It fails when new rules break it.
    #[test]
    fn every_change_of_the_clocks_falls_on_a_half_hour() {
        let (from, until) = (at("2026-01-01T00:00:00Z"), at("2040-01-01T00:00:00Z"));
        for name in jiff::tz::db().available() {
            let Ok(zone) = TimeZone::get(name.as_str()) else {
                continue;
            };
            let changes = zone.following(from).map(|change| change.timestamp());
            for change in changes.take_while(|change| *change < until) {
                assert_eq!(change.as_second() % 1800, 0, "{name} at {change}");
            }
        }
        assert_eq!(next_look(0), 30 * MINUTE);
        assert_eq!(next_look(30 * MINUTE - 1), 30 * MINUTE);
        assert_eq!(next_look(30 * MINUTE), 60 * MINUTE);
    }

    #[test]
    fn the_day_ends_at_midnight_where_the_user_is() {
        let end = |zone: &str, now: &str| {
            let end = end_of_day(at(now), &TimeZone::get(zone).unwrap()).unwrap();
            Timestamp::from_millisecond(end).unwrap()
        };
        let sao_paulo = "America/Sao_Paulo";
        assert_eq!(
            end(sao_paulo, "2026-05-11T15:00:00Z"),
            at("2026-05-12T03:00:00Z")
        );
        assert_eq!(
            end(sao_paulo, "2026-05-12T03:00:00Z"),
            at("2026-05-13T03:00:00Z")
        );
        // A day of 23 hours.
        assert_eq!(
            end("Europe/Lisbon", "2026-03-29T00:30:00Z"),
            at("2026-03-29T23:00:00Z")
        );
    }

    #[test]
    fn a_city_is_found_as_it_is_typed() {
        assert_eq!(search(" são paulo "), ["America/Sao_Paulo"]);
        assert_eq!(search("LISBON"), ["Europe/Lisbon"]);
        assert_eq!(search("europe/lisbon"), ["Europe/Lisbon"]);
        assert_eq!(search("Europe/"), search("europe/"));
        assert!(search("atlantis").is_empty());
        // No places: in `Etc/GMT-3` the sign even means the opposite.
        for name in [
            "GMT-3",
            "UTC",
            "GMT0",
            "EST5EDT",
            "etc/",
            "US/Eastern",
            "GMT",
        ] {
            assert!(search(name).is_empty(), "{name}");
        }
        assert!(search("  ").is_empty());
    }
}
