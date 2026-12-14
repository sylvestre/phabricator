//! `PhabricatorMotivatorProfileMenuItem`: a home menu item showing a
//! fact of the day as its tooltip.

use phab_core::Config;

/// `getOptions()`: the sources and their names.
pub(super) const SOURCES: [(&str, &str); 1] = [("catfacts", "Cat Facts")];

/// `getCatFacts()`.
const CAT_FACTS: [&str; 30] = [
    "Cats purr when they are happy, upset, or asleep.",
    "The first cats evolved on the savannah about 8,000 years ago.",
    "Cats have a tail, two feet, between one and three ears, and two other feet.",
    "Cats use their keen sense of smell to avoid feeling empathy.",
    "The first cats evolved in swamps about 65 years ago.",
    "You can tell how warm a cat is by examining the coloration: cooler areas are darker.",
    "Cat tails are flexible because they contain thousands of tiny bones.",
    "A cattail is a wetland plant with an appearance that resembles the tail of a cat.",
    "Cats must eat a diet rich in fish to replace the tiny bones in their tails.",
    "Cats are stealthy predators and nearly invisible to radar.",
    "Cats use a special type of magnetism to help them land on their feet.",
    "A cat can run seven times faster than a human, but only for a short distance.",
    "The largest recorded cat was nearly 11 inches long from nose to tail.",
    "Not all cats can retract their claws, but most of them can.",
    "In the wild, cats and raccoons sometimes hunt together in packs.",
    "The Spanish word for cat is \"cato\". The biggest cat is called \"el cato\".",
    "The Japanese word for cat is \"kome\", which is also the word for rice. Japanese cats \
     love to eat rice, so the two are synonymous.",
    "Cats have five pointy ends.",
    "cat -A can find mice hiding in files.",
    "A cat's visual, olfactory, and auditory senses, Contribute to their hunting skills and \
     natural defenses.",
    "Cats with high self-esteem seek out high perches to launch their attacks. Watch out!",
    "Cats prefer vanilla ice cream.",
    "Taco cat spelled backwards is taco cat.",
    "Cats will often bring you their prey because they feel sorry for your inability to hunt.",
    "Cats spend most of their time plotting to kill their owner.",
    "Outside of the CAT scan, cats have made almost no contributions to modern medicine.",
    "In ancient Egypt, the cat-god Horus watched over all cats.",
    "The word \"catastrophe\" has no etymological relationship to the word \"cat\".",
    "Many cats appear black in low light, suffering a -2 modifier to luck rolls.",
    "The popular trivia game \"World of Warcraft\" features a race of cat people called the \
     Khajiit.",
];

/// `getDisplayName()`: the source's name, when the item names a known
/// one.
pub(super) fn display_name(source: Option<&str>) -> String {
    match SOURCES.iter().find(|(key, _)| Some(*key) == source) {
        Some((_, name)) => format!("Motivator: {name}"),
        None => "Motivator".to_owned(),
    }
}

/// `selectFact()`: a fact a day, from the year and the day of the year
/// (`date('Y')`, `date('z')`) in PHP's default time zone.
pub(super) fn fact_of_the_day(config: &Config, now: i64) -> &'static str {
    let zone = phab_app_settings::setting::default_timezone(config);
    let (year, day) = jiff::Timestamp::from_second(now)
        .ok()
        .and_then(|timestamp| {
            jiff::tz::TimeZone::get(&zone)
                .ok()
                .map(|zone| timestamp.to_zoned(zone))
        })
        .map_or((1970, 0), |date| {
            (i64::from(date.year()), i64::from(date.day_of_year()) - 1)
        });
    fact(year, day)
}

/// The fact of `year`'s day `day` (from 0).
fn fact(year: i64, day: i64) -> &'static str {
    let mut seed = year * 366 + day;
    for _ in 0..32 {
        seed = (1_664_525 * seed + 1_013_904_223) % (1 << 31);
    }
    let count = i64::try_from(CAT_FACTS.len()).unwrap_or(1);
    let index = usize::try_from(seed.rem_euclid(count)).unwrap_or(0);
    CAT_FACTS[index]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn picks_the_fact_php_picks() {
        // `selectFact()` on 2026-12-14 (day 347) picks the 30th fact.
        assert_eq!(fact(2026, 347), CAT_FACTS[29]);
        assert_eq!(display_name(Some("catfacts")), "Motivator: Cat Facts");
        assert_eq!(display_name(Some("dogfacts")), "Motivator");
        assert_eq!(display_name(None), "Motivator");
    }
}
