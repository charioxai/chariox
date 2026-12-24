//! Portable phone-number normalization and comparison used by both Contacts and Calls.

fn digits(number: &str) -> String {
    number
        .chars()
        .filter(char::is_ascii_digit)
        .collect::<String>()
}

/// A phone number as it is dialled: its digits, and whether they start with a country code.
struct Dialled {
    international: bool,
    digits: String,
}

impl Dialled {
    fn of(number: &str) -> Option<Self> {
        let all = digits(number);
        let plus = number
            .chars()
            .find(|character| character.is_ascii_digit() || *character == '+')
            == Some('+');
        let (international, digits) = if plus {
            (true, all)
        } else if let Some(rest) = all.strip_prefix("00") {
            // `00` is how most networks dial what is written `+`.
            (true, rest.to_owned())
        } else {
            (false, all)
        };
        (!digits.is_empty()).then_some(Self {
            international,
            digits,
        })
    }

    /// The digits without the `0` many countries dial before a number inside the country.
    fn without_trunk_zero(&self) -> &str {
        self.digits.strip_prefix('0').unwrap_or(&self.digits)
    }

    /// Whether this number with a country code is `national` seen from abroad: the country
    /// code, which is one to three digits, then the national number with or without its `0`.
    fn is_abroad_form_of(&self, national: &Self) -> bool {
        [national.digits.as_str(), national.without_trunk_zero()]
            .into_iter()
            .any(|national| {
                self.digits
                    .strip_suffix(national)
                    .is_some_and(|country| (1..=3).contains(&country.len()))
            })
    }
}

/// Whether two numbers written differently reach the same phone: spaces, dashes, brackets and
/// dots do not count, and a number written without its country code is the same as the one
/// written with it, as a caller's number arrives in one form and is saved in the other.
pub fn same_number(one: &str, other: &str) -> bool {
    let (Some(one), Some(other)) = (Dialled::of(one), Dialled::of(other)) else {
        return false;
    };
    match (one.international, other.international) {
        (true, true) => one.digits == other.digits,
        (false, false) => one.without_trunk_zero() == other.without_trunk_zero(),
        (true, false) => one.is_abroad_form_of(&other),
        (false, true) => other.is_abroad_form_of(&one),
    }
}

pub fn same_phone_number(one: &str, other: &str) -> bool {
    same_number(one, other)
}

/// How the person's own word for somebody is compared: "My brother" is "brother".
pub fn other_name(text: &str) -> String {
    let text = text.trim().to_lowercase();
    text.strip_prefix("my ").unwrap_or(&text).trim().to_owned()
}

/// Each part of a note or nickname between commas, full stops and line ends, as [`other_name`] writes it.
pub fn other_names_in(text: &str) -> impl Iterator<Item = String> + '_ {
    text.split([',', ';', '.', '\n'])
        .map(other_name)
        .filter(|name| !name.is_empty())
}
