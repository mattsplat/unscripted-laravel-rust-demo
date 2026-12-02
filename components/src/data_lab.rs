//! Data lab: search, filter, sort and group 100,000 rows in the browser, and analyze a CSV you
//! drop in, which never leaves your machine.
//!
//! The rows never go in the component's state: state is JSON on every `u-model` set and every
//! render. They live in a thread-local `Store` (the browser runs this single-threaded), and the
//! state holds only the settings, the page of rows on screen, the groups and the timings.
//!
//! Tables are columnar. Text columns are dictionary-encoded (each distinct value once, and a
//! `u32` per row), so searching looks at each distinct value once, sorting compares integers,
//! and grouping is an array of counters. The sorted order, the matching rows and the groups are
//! cached by what made them, so paging through results costs microseconds.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use unscripted_ui::{Component, actions};

const GENERATED_ROWS: usize = 100_000;
const SEED: u64 = 42;
const PER_PAGE: usize = 50;
const TOP_GROUPS: usize = 20;

// ---- The data -------------------------------------------------------------------------------

pub struct Table {
    pub columns: Vec<Col>,
    pub len: usize,
}

pub struct Col {
    pub name: String,
    pub data: Data,
    /// Looked in by the search box.
    pub search: bool,
    /// Offered for group-by.
    pub group: bool,
    /// Offered as the number the range filter and the groups' sum and average use.
    pub measure: bool,
    /// For numbers shown by formatting: decimals, and thousands separators.
    pub decimals: usize,
    pub commas: bool,
}

pub enum Data {
    /// `ids[row]` indexes `dict`. `lower` is `dict` lowercased, for search; `rank` is each
    /// entry's place in sorted order, for sorting.
    Text {
        dict: Vec<String>,
        lower: Vec<String>,
        rank: Vec<u32>,
        ids: Vec<u32>,
    },
    /// Missing values are NaN. `raw` is the text as the CSV had it, for showing.
    Num {
        values: Vec<f64>,
        raw: Option<Vec<String>>,
    },
}

impl Col {
    fn text(name: &str, dict: Vec<String>, ids: Vec<u32>) -> Self {
        let lower: Vec<String> = dict.iter().map(|s| s.to_lowercase()).collect();
        let mut sorted: Vec<u32> = (0..dict.len() as u32).collect();
        sorted.sort_by(|&a, &b| {
            lower[a as usize]
                .cmp(&lower[b as usize])
                .then_with(|| dict[a as usize].cmp(&dict[b as usize]))
        });
        let mut rank = vec![0u32; dict.len()];
        for (place, &id) in sorted.iter().enumerate() {
            rank[id as usize] = place as u32;
        }
        let distinct = dict.len();
        Col {
            name: name.into(),
            data: Data::Text {
                dict,
                lower,
                rank,
                ids,
            },
            search: true,
            group: distinct > 1 && distinct <= 5_000,
            measure: false,
            decimals: 0,
            commas: false,
        }
    }

    fn num(name: &str, values: Vec<f64>, raw: Option<Vec<String>>) -> Self {
        Col {
            name: name.into(),
            data: Data::Num { values, raw },
            search: false,
            group: false,
            measure: true,
            decimals: 2,
            commas: true,
        }
    }

    fn numeric(&self) -> bool {
        matches!(self.data, Data::Num { .. })
    }

    /// Distinct values, for a text column.
    fn distinct(&self) -> usize {
        match &self.data {
            Data::Text { dict, .. } => dict.len(),
            Data::Num { .. } => 0,
        }
    }

    fn cell(&self, row: usize) -> String {
        match &self.data {
            Data::Text { dict, ids, .. } => dict[ids[row] as usize].clone(),
            Data::Num { raw: Some(raw), .. } => raw[row].clone(),
            Data::Num { values, raw: None } => fmt_num(values[row], self.decimals, self.commas),
        }
    }
}

impl Table {
    fn column(&self, name: &str) -> Option<usize> {
        self.columns.iter().position(|c| c.name == name)
    }
}

// ---- Generating rows ----------------------------------------------------------------------------

/// SplitMix64: small, fast, and the same everywhere.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Rng(seed)
    }

    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// In `0..n`.
    pub fn below(&mut self, n: usize) -> usize {
        (((self.next() >> 32) * n as u64) >> 32) as usize
    }

    /// In `[0, 1)`.
    pub fn unit(&mut self) -> f64 {
        (self.next() >> 11) as f64 / (1u64 << 53) as f64
    }
}

const FIRST: &[&str] = &[
    "Ada", "Alan", "Amara", "Ben", "Carmen", "Chen", "Dara", "Diego", "Elena", "Emeka", "Farah",
    "Felix", "Grace", "Hana", "Hugo", "Ines", "Ivan", "Jade", "Jonas", "Kai", "Lena", "Liam",
    "Maya", "Mateo", "Nadia", "Noah", "Olga", "Omar", "Priya", "Quinn", "Rosa", "Sami", "Sofia",
    "Tariq", "Uma", "Victor", "Wei", "Yara", "Yusuf", "Zoe",
];
const LAST: &[&str] = &[
    "Abbott", "Barros", "Chang", "Dubois", "Eriksen", "Fischer", "Garcia", "Haddad", "Ito",
    "Jensen", "Kowalski", "Lopez", "Moreau", "Nakamura", "Okafor", "Patel", "Quist", "Rossi",
    "Silva", "Tanaka", "Ueda", "Varga", "Walsh", "Xu", "Yilmaz", "Zimmer", "Novak", "Reyes", "Kim",
    "Murphy", "Schmidt", "Costa", "Larsen", "Bauer", "Ahmed", "Hughes", "Petrov", "Santos",
    "Nguyen", "Weber",
];
const COMPANY_A: &[&str] = &[
    "Acme", "Blue", "Cedar", "Delta", "Ember", "Falcon", "Granite", "Harbor", "Iris", "Juniper",
    "Kestrel", "Lumen", "Maple", "Nimbus", "Orbit", "Pioneer", "Quartz", "Redwood", "Summit",
    "Tidal", "Umbra", "Vertex", "Willow", "Zenith",
];
const COMPANY_B: &[&str] = &[
    "Labs",
    "Logistics",
    "Foods",
    "Health",
    "Robotics",
    "Media",
    "Energy",
    "Capital",
    "Studios",
    "Systems",
    "Supply",
    "Works",
];
/// Cities and their countries.
const CITIES: &[(&str, &str)] = &[
    ("Amsterdam", "Netherlands"),
    ("Rotterdam", "Netherlands"),
    ("Berlin", "Germany"),
    ("Munich", "Germany"),
    ("Hamburg", "Germany"),
    ("Paris", "France"),
    ("Lyon", "France"),
    ("Marseille", "France"),
    ("Madrid", "Spain"),
    ("Barcelona", "Spain"),
    ("Valencia", "Spain"),
    ("Lisbon", "Portugal"),
    ("Porto", "Portugal"),
    ("Rome", "Italy"),
    ("Milan", "Italy"),
    ("Naples", "Italy"),
    ("London", "United Kingdom"),
    ("Manchester", "United Kingdom"),
    ("Edinburgh", "United Kingdom"),
    ("Dublin", "Ireland"),
    ("Stockholm", "Sweden"),
    ("Oslo", "Norway"),
    ("Copenhagen", "Denmark"),
    ("Helsinki", "Finland"),
    ("Warsaw", "Poland"),
    ("Prague", "Czechia"),
    ("Vienna", "Austria"),
    ("Zurich", "Switzerland"),
    ("New York", "United States"),
    ("Chicago", "United States"),
    ("Austin", "United States"),
    ("Seattle", "United States"),
    ("Toronto", "Canada"),
    ("Montreal", "Canada"),
    ("Mexico City", "Mexico"),
    ("São Paulo", "Brazil"),
    ("Buenos Aires", "Argentina"),
    ("Tokyo", "Japan"),
    ("Osaka", "Japan"),
    ("Seoul", "South Korea"),
    ("Singapore", "Singapore"),
    ("Sydney", "Australia"),
    ("Melbourne", "Australia"),
    ("Auckland", "New Zealand"),
    ("Lagos", "Nigeria"),
    ("Nairobi", "Kenya"),
    ("Cape Town", "South Africa"),
    ("Mumbai", "India"),
    ("Bangalore", "India"),
    ("Dubai", "United Arab Emirates"),
];
/// Statuses, and how many in a hundred have each.
const STATUSES: &[(&str, usize)] = &[
    ("active", 52),
    ("pending", 18),
    ("paused", 10),
    ("overdue", 12),
    ("cancelled", 8),
];

/// `rows` rows, the same every time for the same seed.
pub fn generate(rows: usize, seed: u64) -> Table {
    let mut rng = Rng::new(seed);

    let names: Vec<String> = FIRST
        .iter()
        .flat_map(|f| LAST.iter().map(move |l| format!("{f} {l}")))
        .collect();
    let companies: Vec<String> = COMPANY_A
        .iter()
        .flat_map(|a| COMPANY_B.iter().map(move |b| format!("{a} {b}")))
        .collect();
    let cities: Vec<String> = CITIES.iter().map(|(c, _)| c.to_string()).collect();
    let mut countries: Vec<String> = Vec::new();
    let country_of: Vec<u32> = CITIES
        .iter()
        .map(
            |(_, country)| match countries.iter().position(|c| c == country) {
                Some(i) => i as u32,
                None => {
                    countries.push(country.to_string());
                    countries.len() as u32 - 1
                }
            },
        )
        .collect();
    let statuses: Vec<String> = STATUSES.iter().map(|(s, _)| s.to_string()).collect();
    // Every day of 2023 to 2025.
    let mut dates = Vec::new();
    for year in 2023..=2025 {
        let leap = year % 4 == 0;
        for (month, days) in [
            31,
            if leap { 29 } else { 28 },
            31,
            30,
            31,
            30,
            31,
            31,
            30,
            31,
            30,
            31,
        ]
        .into_iter()
        .enumerate()
        {
            for day in 1..=days {
                dates.push(format!("{year}-{:02}-{day:02}", month + 1));
            }
        }
    }

    let (mut id, mut name, mut company, mut city, mut country, mut status, mut amount, mut date) = (
        Vec::with_capacity(rows),
        Vec::with_capacity(rows),
        Vec::with_capacity(rows),
        Vec::with_capacity(rows),
        Vec::with_capacity(rows),
        Vec::with_capacity(rows),
        Vec::with_capacity(rows),
        Vec::with_capacity(rows),
    );
    // Some companies and cities are much bigger than others: pick with a skew.
    let skewed = |rng: &mut Rng, n: usize| ((rng.unit() * rng.unit()) * n as f64) as usize;
    for row in 0..rows {
        id.push((row + 1) as f64);
        name.push(rng.below(names.len()) as u32);
        company.push(skewed(&mut rng, companies.len()) as u32);
        let c = skewed(&mut rng, cities.len());
        city.push(c as u32);
        country.push(country_of[c]);
        let mut roll = rng.below(100);
        let mut s = 0;
        while roll >= STATUSES[s].1 {
            roll -= STATUSES[s].1;
            s += 1;
        }
        status.push(s as u32);
        // Mostly small, now and then large: to the cent.
        let u = rng.unit();
        amount.push(((5.0 + u * u * u * 19_995.0) * 100.0).round() / 100.0);
        date.push(rng.below(dates.len()) as u32);
    }

    let mut id = Col::num("id", id, None);
    (id.measure, id.decimals, id.commas) = (false, 0, false);
    let mut name = Col::text("name", names, name);
    name.group = false;
    let mut country = Col::text("country", countries, country);
    country.search = false;
    let mut status = Col::text("status", statuses, status);
    status.search = false;
    let mut date = Col::text("date", dates, date);
    (date.search, date.group) = (false, false);
    Table {
        columns: vec![
            id,
            name,
            Col::text("company", companies, company),
            Col::text("city", cities, city),
            country,
            status,
            Col::num("amount", amount, None),
            date,
        ],
        len: rows,
    }
}

// ---- Reading CSV --------------------------------------------------------------------------------

/// The likeliest delimiter, from the first line: comma, semicolon or tab.
fn delimiter(text: &str) -> u8 {
    let line = text.lines().next().unwrap_or_default();
    let count = |d: char| line.matches(d).count();
    [(b',', count(',')), (b';', count(';')), (b'\t', count('\t'))]
        .into_iter()
        .max_by_key(|&(d, n)| (n, d == b','))
        .map_or(b',', |(d, _)| d)
}

/// Records, as RFC 4180 has them: quoted fields may hold delimiters, newlines and `""` for a
/// quote. A byte-order mark and blank lines are skipped; `\r\n` and `\n` both end a record.
pub fn parse_csv(text: &str) -> Vec<Vec<String>> {
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    let delim = delimiter(text);
    let bytes = text.as_bytes();
    let mut records = Vec::new();
    let mut record: Vec<String> = Vec::new();
    let mut field: Vec<u8> = Vec::new();
    let (mut quoted, mut in_quotes) = (false, false);
    // Delimiters, quotes and newlines are ASCII, so fields split only at char boundaries.
    let take = |field: &mut Vec<u8>| String::from_utf8(std::mem::take(field)).unwrap_or_default();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        if in_quotes {
            if b == b'"' {
                if bytes.get(i + 1) == Some(&b'"') {
                    field.push(b'"');
                    i += 1;
                } else {
                    in_quotes = false;
                }
            } else {
                field.push(b);
            }
        } else if b == b'"' && field.is_empty() && !quoted {
            (quoted, in_quotes) = (true, true);
        } else if b == delim {
            record.push(take(&mut field));
            quoted = false;
        } else if b == b'\n' || b == b'\r' {
            if b == b'\r' && bytes.get(i + 1) == Some(&b'\n') {
                i += 1;
            }
            if !record.is_empty() || !field.is_empty() || quoted {
                record.push(take(&mut field));
                records.push(std::mem::take(&mut record));
            }
            quoted = false;
        } else {
            field.push(b);
        }
        i += 1;
    }
    if !record.is_empty() || !field.is_empty() || quoted {
        record.push(take(&mut field));
        records.push(record);
    }
    records
}

/// A number, as a CSV cell might hold one.
fn number(cell: &str) -> Option<f64> {
    let cell = cell.trim();
    if !cell.bytes().any(|b| b.is_ascii_digit()) {
        return None;
    }
    cell.parse::<f64>().ok().filter(|v| v.is_finite())
}

/// The first record names the columns. Columns whose every non-empty cell is a number are
/// numbers; the rest are text.
pub fn table_from_csv(text: &str) -> Result<(Table, usize), String> {
    let mut records = parse_csv(text).into_iter();
    let header = records.next().ok_or("The file is empty.")?;
    let mut names: Vec<String> = Vec::new();
    for (i, name) in header.iter().enumerate() {
        let base = if name.trim().is_empty() {
            format!("column {}", i + 1)
        } else {
            name.trim().to_owned()
        };
        let mut name = base.clone();
        let mut n = 2;
        while names.contains(&name) {
            name = format!("{base} ({n})");
            n += 1;
        }
        names.push(name);
    }
    let width = names.len();
    let mut cells: Vec<Vec<String>> = vec![Vec::new(); width];
    let mut ragged = 0;
    for mut record in records {
        if record.len() != width {
            ragged += 1;
            record.resize(width, String::new());
        }
        for (column, cell) in cells.iter_mut().zip(record) {
            column.push(cell);
        }
    }
    let len = cells.first().map_or(0, Vec::len);
    if len == 0 {
        return Err("The file has a header row but no rows under it.".into());
    }
    let mut columns = Vec::with_capacity(width);
    for (name, column) in names.iter().zip(cells) {
        let numeric = column.iter().any(|c| !c.trim().is_empty())
            && column
                .iter()
                .all(|c| c.trim().is_empty() || number(c).is_some());
        if numeric {
            let values = column
                .iter()
                .map(|c| number(c).unwrap_or(f64::NAN))
                .collect();
            columns.push(Col::num(name, values, Some(column)));
        } else {
            let mut seen: HashMap<String, u32> = HashMap::new();
            let mut dict = Vec::new();
            let ids = column
                .into_iter()
                .map(|cell| {
                    *seen.entry(cell).or_insert_with_key(|cell| {
                        dict.push(cell.clone());
                        dict.len() as u32 - 1
                    })
                })
                .collect();
            let col = Col::text(name, dict, ids);
            columns.push(col);
        }
    }
    Ok((Table { columns, len }, ragged))
}

// ---- Searching, sorting and grouping ---------------------------------------------------------------

/// Row numbers in order of the column (missing numbers last either way), or as they came.
pub fn sorted_order(table: &Table, sort: Option<usize>, desc: bool) -> Vec<u32> {
    let mut order: Vec<u32> = (0..table.len as u32).collect();
    let Some(column) = sort.and_then(|i| table.columns.get(i)) else {
        return order;
    };
    match &column.data {
        Data::Text { rank, ids, .. } => {
            let key = |r: &u32| rank[ids[*r as usize] as usize];
            if desc {
                order.sort_by_key(|r| std::cmp::Reverse(key(r)))
            } else {
                order.sort_by_key(key)
            }
        }
        Data::Num { values, .. } => order.sort_by(|&a, &b| {
            let (x, y) = (values[a as usize], values[b as usize]);
            match (x.is_nan(), y.is_nan()) {
                (true, true) => std::cmp::Ordering::Equal,
                (true, false) => std::cmp::Ordering::Greater,
                (false, true) => std::cmp::Ordering::Less,
                _ if desc => y.total_cmp(&x),
                _ => x.total_cmp(&y),
            }
        }),
    }
    order
}

pub struct Filters<'a> {
    /// Words, each of which some searched column must contain (ignoring case).
    pub q: &'a str,
    /// A text column and the value it must have.
    pub equals: Option<(usize, &'a str)>,
    /// A number column, and its least and greatest values.
    pub range: Option<(usize, Option<f64>, Option<f64>)>,
}

/// The rows of `order` that pass, in that order.
pub fn filter_rows(table: &Table, order: &[u32], filters: &Filters) -> Vec<u32> {
    // Each word: for each searched column, which of its distinct values contain it.
    let words: Vec<String> = filters
        .q
        .split_whitespace()
        .map(str::to_lowercase)
        .collect();
    let mut tests: Vec<Vec<(&[u32], Vec<bool>)>> = Vec::new();
    for word in &words {
        let mut columns = Vec::new();
        for column in table.columns.iter().filter(|c| c.search) {
            if let Data::Text { lower, ids, .. } = &column.data {
                let hits: Vec<bool> = lower
                    .iter()
                    .map(|value| value.contains(word.as_str()))
                    .collect();
                if hits.iter().any(|&h| h) {
                    columns.push((ids.as_slice(), hits));
                }
            }
        }
        if columns.is_empty() {
            return Vec::new();
        }
        tests.push(columns);
    }
    let equals = match filters.equals {
        Some((column, value)) => match &table.columns[column].data {
            Data::Text { dict, ids, .. } => match dict.iter().position(|v| v == value) {
                Some(id) => Some((ids.as_slice(), id as u32)),
                None => return Vec::new(),
            },
            Data::Num { .. } => None,
        },
        None => None,
    };
    let range = filters
        .range
        .and_then(|(column, min, max)| match &table.columns[column].data {
            Data::Num { values, .. } if min.is_some() || max.is_some() => Some((
                values.as_slice(),
                min.unwrap_or(f64::NEG_INFINITY),
                max.unwrap_or(f64::INFINITY),
            )),
            _ => None,
        });
    order
        .iter()
        .copied()
        .filter(|&row| {
            let r = row as usize;
            equals.is_none_or(|(ids, id)| ids[r] == id)
                && range.is_none_or(|(values, min, max)| values[r] >= min && values[r] <= max)
                && tests
                    .iter()
                    .all(|columns| columns.iter().any(|(ids, hits)| hits[ids[r] as usize]))
        })
        .collect()
}

#[derive(Serialize, Deserialize, Clone, Default, Debug, PartialEq)]
pub struct Group {
    pub name: String,
    pub count: usize,
    pub sum: f64,
    /// Rows with a value to sum.
    pub counted: usize,
}

/// Each value of a text column among `rows`: how many, and the measure's sum. Most rows first.
pub fn group_rows(
    table: &Table,
    rows: &[u32],
    column: usize,
    measure: Option<usize>,
) -> Vec<Group> {
    let Data::Text { dict, ids, .. } = &table.columns[column].data else {
        return Vec::new();
    };
    let values = measure.and_then(|m| match &table.columns[m].data {
        Data::Num { values, .. } => Some(values.as_slice()),
        Data::Text { .. } => None,
    });
    let mut counts = vec![0usize; dict.len()];
    let mut sums = vec![0f64; dict.len()];
    let mut counted = vec![0usize; dict.len()];
    for &row in rows {
        let id = ids[row as usize] as usize;
        counts[id] += 1;
        if let Some(value) = values.map(|v| v[row as usize]).filter(|v| !v.is_nan()) {
            sums[id] += value;
            counted[id] += 1;
        }
    }
    let mut groups: Vec<Group> = (0..dict.len())
        .filter(|&id| counts[id] > 0)
        .map(|id| Group {
            name: dict[id].clone(),
            count: counts[id],
            sum: sums[id],
            counted: counted[id],
        })
        .collect();
    groups.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.name.cmp(&b.name)));
    groups
}

// ---- Showing numbers and times ----------------------------------------------------------------

pub fn fmt_num(value: f64, decimals: usize, commas: bool) -> String {
    if value.is_nan() {
        return String::new();
    }
    let text = format!("{:.*}", decimals, value.abs());
    let (whole, fraction) = text
        .split_once('.')
        .map_or((text.as_str(), None), |(w, f)| (w, Some(f)));
    let mut out = String::new();
    if value < 0.0 && text.bytes().any(|b| b != b'0' && b != b'.') {
        out.push('-');
    }
    for (i, c) in whole.chars().enumerate() {
        if commas && i > 0 && (whole.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    if let Some(fraction) = fraction {
        out.push('.');
        out.push_str(fraction);
    }
    out
}

fn count(n: usize) -> String {
    fmt_num(n as f64, 0, true)
}

pub fn fmt_time(d: Duration) -> String {
    let micros = d.as_secs_f64() * 1e6;
    if micros < 1000.0 {
        format!("{} µs", micros.round() as u64)
    } else if micros < 1e6 {
        format!("{:.1} ms", micros / 1000.0)
    } else {
        format!("{:.2} s", micros / 1e6)
    }
}

fn fmt_bytes(bytes: f64) -> String {
    if bytes < 1024.0 {
        format!("{bytes} B")
    } else if bytes < 1024.0 * 1024.0 {
        format!("{:.1} KB", bytes / 1024.0)
    } else {
        format!("{:.1} MB", bytes / 1024.0 / 1024.0)
    }
}

// ---- The store: the tables, and what was last worked out from them -----------------------------------

#[derive(Default)]
struct Store {
    generated: Option<Rc<Table>>,
    csv: Option<Rc<Table>>,
    /// Bumped for each table loaded, so caches from an earlier one don't match.
    loads: u64,
    order: Option<(String, Rc<Vec<u32>>)>,
    matches: Option<(String, Rc<Vec<u32>>)>,
    groups: Option<(String, Rc<Vec<Group>>)>,
}

thread_local! {
    // The browser runs this single-threaded. On the server the actions that fill it never run.
    static STORE: RefCell<Store> = RefCell::new(Store::default());
}

// ---- The component -------------------------------------------------------------------------------

#[derive(Serialize, Deserialize, Clone, Default)]
pub struct ColumnView {
    name: String,
    numeric: bool,
    /// "▲", "▼" or "".
    arrow: String,
}

#[derive(Serialize, Deserialize, Clone, Default)]
pub struct Choice {
    value: String,
    label: String,
}

#[derive(Serialize, Deserialize, Clone, Default)]
pub struct ChoiceGroup {
    label: String,
    choices: Vec<Choice>,
}

#[derive(Serialize, Deserialize, Clone, Default)]
pub struct GroupView {
    name: String,
    count: String,
    sum: String,
    avg: String,
    /// Its count as a percentage of the largest group's, for its bar.
    share: u32,
}

#[derive(Serialize, Deserialize, Clone, Default)]
pub struct Timings {
    filter: String,
    sort: String,
    group: String,
    page: String,
    total: String,
}

/// A file the page read and sent with `Unscripted.dispatch('csv-loaded', ...)`.
#[derive(Deserialize)]
pub struct CsvFile {
    name: String,
    #[serde(default)]
    size: f64,
    text: String,
}

#[derive(Serialize, Deserialize, Default, Component)]
#[component(template = "templates/data_lab.html", layout = "demos.data_lab")]
pub struct DataLab {
    // What you asked for: the first four are kept in the address bar.
    #[url]
    pub q: String,
    #[url]
    pub sort: String,
    #[url]
    pub desc: bool,
    #[url]
    pub group: String,
    /// `column=value`, or "".
    pub filter: String,
    /// The number column the range filter and the groups' sum and average use.
    pub measure: String,
    pub min: Option<f64>,
    pub max: Option<f64>,
    pub page: usize,

    // What's shown, worked out in the browser.
    /// Whether a table is loaded: the server renders "generating…".
    ready: bool,
    /// "generated" or "csv".
    source: String,
    file: String,
    file_size: String,
    loaded_in: String,
    /// Rows that didn't have the header's number of cells.
    ragged: usize,
    problem: String,
    rows_total: String,
    matching: String,
    matching_n: usize,
    showing: String,
    pages: usize,
    columns: Vec<ColumnView>,
    rows: Vec<Vec<String>>,
    sort_choices: Vec<Choice>,
    filter_choices: Vec<ChoiceGroup>,
    group_choices: Vec<String>,
    measure_choices: Vec<String>,
    groups: Vec<GroupView>,
    /// "5 groups", or "50 groups, the 20 largest shown".
    group_note: String,
    time: Timings,
}

impl DataLab {
    /// Keeps only settings that fit the table: an address-bar sort, say, from another file.
    fn fit(&mut self, table: &Table) {
        if table.column(&self.sort).is_none() {
            (self.sort, self.desc) = (String::new(), false);
        }
        if !table
            .column(&self.group)
            .is_some_and(|i| table.columns[i].group)
        {
            self.group.clear();
        }
        if !self.filter.is_empty() && filter_column(table, &self.filter).is_none() {
            self.filter.clear();
        }
        if !table
            .column(&self.measure)
            .is_some_and(|i| table.columns[i].measure)
        {
            let measures: Vec<&Col> = table.columns.iter().filter(|c| c.measure).collect();
            let pick = measures
                .iter()
                .find(|c| !c.name.eq_ignore_ascii_case("id"))
                .or(measures.first());
            self.measure = pick.map(|c| c.name.clone()).unwrap_or_default();
            (self.min, self.max) = (None, None);
        }
        self.page = self.page.max(1);
    }

    /// Settings for a table just loaded.
    fn reset(&mut self) {
        (
            self.q,
            self.sort,
            self.desc,
            self.group,
            self.filter,
            self.measure,
            self.min,
            self.max,
            self.page,
        ) = (
            String::new(),
            String::new(),
            false,
            String::new(),
            String::new(),
            String::new(),
            None,
            None,
            1,
        );
    }

    /// The choices the controls offer, for the table.
    fn choices(&mut self, table: &Table) {
        self.sort_choices = table
            .columns
            .iter()
            .map(|c| Choice {
                value: c.name.clone(),
                label: c.name.clone(),
            })
            .collect();
        self.filter_choices = table
            .columns
            .iter()
            .filter(|c| (2..=20).contains(&c.distinct()))
            .map(|c| {
                let Data::Text { dict, rank, .. } = &c.data else {
                    unreachable!()
                };
                let mut values: Vec<usize> = (0..dict.len()).collect();
                values.sort_by_key(|&i| rank[i]);
                ChoiceGroup {
                    label: c.name.clone(),
                    choices: values
                        .into_iter()
                        .map(|i| Choice {
                            value: format!("{}={}", c.name, dict[i]),
                            label: if dict[i].is_empty() {
                                "(blank)".into()
                            } else {
                                dict[i].clone()
                            },
                        })
                        .collect(),
                }
            })
            .collect();
        self.group_choices = table
            .columns
            .iter()
            .filter(|c| c.group)
            .map(|c| c.name.clone())
            .collect();
        self.measure_choices = table
            .columns
            .iter()
            .filter(|c| c.measure)
            .map(|c| c.name.clone())
            .collect();
        self.rows_total = count(table.len);
    }

    /// Works out what's shown from the settings, reusing what it can.
    fn refresh(&mut self) {
        let started = Instant::now();
        let source = self.source.clone();
        let Some(table) = STORE.with(|s| {
            let s = s.borrow();
            if source == "csv" {
                s.csv.clone()
            } else {
                s.generated.clone()
            }
        }) else {
            return;
        };
        let loads = STORE.with(|s| s.borrow().loads);
        let sort = table.column(&self.sort);
        let measure = table
            .column(&self.measure)
            .filter(|&i| table.columns[i].measure);
        let cached = "cached".to_owned();

        // 1. The sorted order: it changes only with the sort.
        let key = format!("{loads}|{source}|{}|{}", self.sort, self.desc);
        let t = Instant::now();
        let order = match STORE
            .with(|s| s.borrow().order.clone())
            .filter(|(k, _)| *k == key)
        {
            Some((_, order)) => {
                self.time.sort = cached.clone();
                order
            }
            None => {
                let order = Rc::new(sorted_order(&table, sort, self.desc));
                self.time.sort = fmt_time(t.elapsed());
                STORE.with(|s| s.borrow_mut().order = Some((key.clone(), order.clone())));
                order
            }
        };

        // 2. The rows that match, in that order.
        let key = format!(
            "{key}|{}|{}|{}|{:?}|{:?}",
            self.q.trim(),
            self.filter,
            self.measure,
            self.min,
            self.max
        );
        let t = Instant::now();
        let matches = match STORE
            .with(|s| s.borrow().matches.clone())
            .filter(|(k, _)| *k == key)
        {
            Some((_, matches)) => {
                self.time.filter = cached.clone();
                matches
            }
            None => {
                let filters = Filters {
                    q: &self.q,
                    equals: filter_column(&table, &self.filter)
                        .map(|i| (i, &self.filter[table.columns[i].name.len() + 1..])),
                    range: measure.map(|m| (m, self.min, self.max)),
                };
                let matches = Rc::new(filter_rows(&table, &order, &filters));
                self.time.filter = fmt_time(t.elapsed());
                STORE.with(|s| s.borrow_mut().matches = Some((key.clone(), matches.clone())));
                matches
            }
        };

        // 3. The groups.
        self.groups.clear();
        self.group_note.clear();
        self.time.group.clear();
        if let Some(column) = table
            .column(&self.group)
            .filter(|&i| table.columns[i].group)
        {
            // The order doesn't change the groups, but the cache is keyed by it: simpler, and
            // sorting is rarer than grouping.
            let key = format!("{key}|{}", self.group);
            let t = Instant::now();
            let groups = match STORE
                .with(|s| s.borrow().groups.clone())
                .filter(|(k, _)| *k == key)
            {
                Some((_, groups)) => {
                    self.time.group = cached.clone();
                    groups
                }
                None => {
                    let groups = Rc::new(group_rows(&table, &matches, column, measure));
                    self.time.group = fmt_time(t.elapsed());
                    STORE.with(|s| s.borrow_mut().groups = Some((key, groups.clone())));
                    groups
                }
            };
            let largest = groups.first().map_or(1, |g| g.count.max(1));
            let (decimals, commas) = measure.map_or((2, true), |m| {
                (
                    table.columns[m].decimals.max(2),
                    table.columns[m].commas || table.columns[m].decimals > 0,
                )
            });
            self.groups = groups
                .iter()
                .take(TOP_GROUPS)
                .map(|g| GroupView {
                    name: if g.name.is_empty() {
                        "(blank)".into()
                    } else {
                        g.name.clone()
                    },
                    count: count(g.count),
                    sum: if measure.is_some() {
                        fmt_num(g.sum, decimals, commas)
                    } else {
                        String::new()
                    },
                    avg: if measure.is_some() && g.counted > 0 {
                        fmt_num(g.sum / g.counted as f64, decimals, commas)
                    } else {
                        String::new()
                    },
                    share: (g.count * 100 / largest) as u32,
                })
                .collect();
            self.group_note = match groups.len() {
                1 => "1 group".into(),
                n if n > TOP_GROUPS => {
                    format!("{} groups, the {TOP_GROUPS} largest shown", count(n))
                }
                n => format!("{n} groups"),
            };
        }

        // 4. The page on screen.
        let t = Instant::now();
        self.pages = matches.len().div_ceil(PER_PAGE).max(1);
        self.page = self.page.clamp(1, self.pages);
        let start = (self.page - 1) * PER_PAGE;
        let end = (start + PER_PAGE).min(matches.len());
        self.rows = matches[start..end]
            .iter()
            .map(|&r| table.columns.iter().map(|c| c.cell(r as usize)).collect())
            .collect();
        self.columns = table
            .columns
            .iter()
            .enumerate()
            .map(|(i, c)| ColumnView {
                name: c.name.clone(),
                numeric: c.numeric(),
                arrow: if Some(i) == sort {
                    if self.desc { "▼" } else { "▲" }.into()
                } else {
                    String::new()
                },
            })
            .collect();
        self.matching_n = matches.len();
        self.matching = count(matches.len());
        self.showing = if matches.is_empty() {
            String::new()
        } else {
            format!("{}–{}", count(start + 1), count(end))
        };
        self.time.page = fmt_time(t.elapsed());
        self.time.total = fmt_time(started.elapsed());
    }

    fn load(&mut self, table: Rc<Table>, source: &str) {
        self.choices(&table);
        self.fit(&table);
        STORE.with(|s| {
            let mut s = s.borrow_mut();
            s.loads += 1;
            if source == "csv" {
                s.csv = Some(table)
            } else {
                s.generated = Some(table)
            }
        });
        self.source = source.into();
        self.ready = true;
        self.refresh();
    }
}

/// The column a `column=value` filter is on.
fn filter_column(table: &Table, filter: &str) -> Option<usize> {
    table.columns.iter().position(|c| {
        !c.numeric()
            && filter.len() > c.name.len()
            && filter.starts_with(&c.name)
            && filter.as_bytes()[c.name.len()] == b'='
    })
}

#[actions]
impl DataLab {
    /// When the component first appears in the browser: makes the 100,000 rows.
    pub fn generate(&mut self) {
        let existing = STORE.with(|s| s.borrow().generated.clone());
        let table = match existing {
            Some(table) => table,
            None => {
                let started = Instant::now();
                let table = generate(GENERATED_ROWS, SEED);
                self.loaded_in = fmt_time(started.elapsed());
                Rc::new(table)
            }
        };
        self.load(table, "generated");
    }

    /// Back from a CSV to the generated rows.
    pub fn use_generated(&mut self) {
        self.reset();
        (self.file, self.file_size, self.problem, self.ragged) =
            (String::new(), String::new(), String::new(), 0);
        STORE.with(|s| s.borrow_mut().csv = None);
        let started = Instant::now();
        let table = generate(GENERATED_ROWS, SEED);
        self.loaded_in = fmt_time(started.elapsed());
        self.load(Rc::new(table), "generated");
    }

    pub fn sort_by(&mut self, column: usize) {
        let Some(name) = self.columns.get(column).map(|c| c.name.clone()) else {
            return;
        };
        if self.sort == name {
            self.desc = !self.desc;
        } else {
            (self.sort, self.desc) = (name, false);
        }
        self.page = 1;
        self.refresh();
    }

    pub fn go(&mut self, page: usize) {
        self.page = page;
        self.refresh();
    }

    pub fn clear(&mut self) {
        (
            self.q,
            self.filter,
            self.min,
            self.max,
            self.group,
            self.sort,
            self.desc,
            self.page,
        ) = (
            String::new(),
            String::new(),
            None,
            None,
            String::new(),
            String::new(),
            false,
            1,
        );
        self.refresh();
    }

    /// The page read a file: it was never uploaded.
    #[on("csv-loaded")]
    pub fn csv_loaded(&mut self, file: CsvFile) {
        let started = Instant::now();
        match table_from_csv(&file.text) {
            Ok((table, ragged)) => {
                self.loaded_in = fmt_time(started.elapsed());
                (self.file, self.file_size, self.problem, self.ragged) =
                    (file.name, fmt_bytes(file.size), String::new(), ragged);
                self.reset();
                self.load(Rc::new(table), "csv");
            }
            Err(error) => self.problem = format!("{}: {error}", file.name),
        }
    }

    #[on("csv-error")]
    pub fn csv_error(&mut self, message: String) {
        self.problem = message;
    }

    fn updated(&mut self, field: &str) {
        if field != "page" {
            self.page = 1;
        }
        self.refresh();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cells(table: &Table, row: usize) -> Vec<String> {
        table.columns.iter().map(|c| c.cell(row)).collect()
    }

    #[test]
    fn generating_is_deterministic() {
        let (a, b) = (generate(1_000, 7), generate(1_000, 7));
        assert_eq!(a.len, 1_000);
        assert_eq!(a.columns.len(), 8);
        for row in [0, 1, 500, 999] {
            assert_eq!(cells(&a, row), cells(&b, row));
        }
        assert_ne!(cells(&a, 0)[1..], cells(&generate(1_000, 8), 0)[1..]);
        assert_eq!(cells(&a, 0)[0], "1");
        let date = &cells(&a, 3)[7];
        assert!(date.len() == 10 && date.starts_with("202"), "{date}");
    }

    #[test]
    fn cities_are_in_their_countries() {
        let t = generate(2_000, 1);
        let (city, country) = (t.column("city").unwrap(), t.column("country").unwrap());
        for row in 0..t.len {
            let (c, k) = (t.columns[city].cell(row), t.columns[country].cell(row));
            assert!(CITIES.contains(&(c.as_str(), k.as_str())), "{c} {k}");
        }
    }

    #[test]
    fn searching_matches_every_word_in_any_searched_column() {
        let t = generate(5_000, 3);
        let order = sorted_order(&t, None, false);
        let q = |q: &str| {
            filter_rows(
                &t,
                &order,
                &Filters {
                    q,
                    equals: None,
                    range: None,
                },
            )
        };
        let all = q("");
        assert_eq!(all.len(), 5_000);
        let hits = q("BERLIN");
        assert!(!hits.is_empty());
        assert!(
            hits.iter()
                .all(|&r| t.columns[3].cell(r as usize) == "Berlin")
        );
        // Country isn't searched.
        assert!(q("germany").is_empty());
        let both = q("ada berlin");
        assert!(
            both.iter()
                .all(|&r| t.columns[1].cell(r as usize).starts_with("Ada ")
                    && t.columns[3].cell(r as usize) == "Berlin")
        );
        assert!(q("zzzz").is_empty());
    }

    #[test]
    fn filtering_by_value_and_range() {
        let t = generate(5_000, 3);
        let order = sorted_order(&t, None, false);
        let status = t.column("status").unwrap();
        let amount = t.column("amount").unwrap();
        let rows = filter_rows(
            &t,
            &order,
            &Filters {
                q: "",
                equals: Some((status, "overdue")),
                range: Some((amount, Some(100.0), Some(500.0))),
            },
        );
        assert!(!rows.is_empty());
        let Data::Num { values, .. } = &t.columns[amount].data else {
            panic!()
        };
        for &r in &rows {
            assert_eq!(t.columns[status].cell(r as usize), "overdue");
            assert!((100.0..=500.0).contains(&values[r as usize]));
        }
        assert!(
            filter_rows(
                &t,
                &order,
                &Filters {
                    q: "",
                    equals: Some((status, "nope")),
                    range: None
                }
            )
            .is_empty()
        );
        assert_eq!(filter_column(&t, "status=overdue"), Some(status));
        assert_eq!(filter_column(&t, "statu=overdue"), None);
    }

    #[test]
    fn sorting() {
        let t = generate(3_000, 5);
        let amount = t.column("amount").unwrap();
        let Data::Num { values, .. } = &t.columns[amount].data else {
            panic!()
        };
        let asc = sorted_order(&t, Some(amount), false);
        assert!(
            asc.windows(2)
                .all(|w| values[w[0] as usize] <= values[w[1] as usize])
        );
        let desc = sorted_order(&t, Some(amount), true);
        assert!(
            desc.windows(2)
                .all(|w| values[w[0] as usize] >= values[w[1] as usize])
        );
        let name = t.column("name").unwrap();
        let by_name = sorted_order(&t, Some(name), false);
        let names: Vec<String> = by_name
            .iter()
            .map(|&r| t.columns[name].cell(r as usize).to_lowercase())
            .collect();
        assert!(names.windows(2).all(|w| w[0] <= w[1]));
        let date = t.column("date").unwrap();
        let by_date = sorted_order(&t, Some(date), true);
        let dates: Vec<String> = by_date
            .iter()
            .map(|&r| t.columns[date].cell(r as usize))
            .collect();
        assert!(dates.windows(2).all(|w| w[0] >= w[1]));
    }

    #[test]
    fn grouping() {
        let t = generate(10_000, 9);
        let rows: Vec<u32> = (0..10_000).collect();
        let status = t.column("status").unwrap();
        let amount = t.column("amount").unwrap();
        let groups = group_rows(&t, &rows, status, Some(amount));
        assert_eq!(groups.len(), 5);
        assert_eq!(groups.iter().map(|g| g.count).sum::<usize>(), 10_000);
        assert_eq!(groups[0].name, "active");
        assert!(groups.windows(2).all(|w| w[0].count >= w[1].count));
        let Data::Num { values, .. } = &t.columns[amount].data else {
            panic!()
        };
        let total: f64 = values.iter().sum();
        assert!((groups.iter().map(|g| g.sum).sum::<f64>() - total).abs() < 1e-3);
    }

    #[test]
    fn csv_quotes_newlines_and_delimiters() {
        let text = "\u{feff}name,note,qty\r\n\"Smith, Jo\",\"said \"\"hi\"\"\nthen left\",3\r\n\r\nAl,,4.5\nBo,plain,\n\"\",x,1";
        let records = parse_csv(text);
        assert_eq!(
            records,
            vec![
                vec!["name", "note", "qty"],
                vec!["Smith, Jo", "said \"hi\"\nthen left", "3"],
                vec!["Al", "", "4.5"],
                vec!["Bo", "plain", ""],
                vec!["", "x", "1"],
            ]
        );
        assert_eq!(
            parse_csv("a;b\n1;2\n"),
            vec![vec!["a", "b"], vec!["1", "2"]]
        );
        assert_eq!(
            parse_csv("a\tb\n1\t2"),
            vec![vec!["a", "b"], vec!["1", "2"]]
        );
        assert_eq!(
            parse_csv("é,ü\n\"ñ\",ß"),
            vec![vec!["é", "ü"], vec!["ñ", "ß"]]
        );
        assert!(parse_csv("").is_empty());
    }

    #[test]
    fn csv_columns_get_types() {
        let (t, ragged) =
            table_from_csv("city,amount,,city\nOslo,10,a,x\nRome,2.5,b\nOslo,,c,y\n").unwrap();
        assert_eq!(ragged, 1);
        assert_eq!(t.len, 3);
        let names: Vec<&str> = t.columns.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(names, ["city", "amount", "column 3", "city (2)"]);
        assert!(!t.columns[0].numeric() && t.columns[1].numeric());
        assert_eq!(t.columns[1].cell(1), "2.5");
        let order = sorted_order(&t, Some(1), true);
        assert_eq!(order, [0, 1, 2]); // the blank last
        let groups = group_rows(&t, &[0, 1, 2], 0, Some(1));
        assert_eq!(
            groups[0],
            Group {
                name: "Oslo".into(),
                count: 2,
                sum: 10.0,
                counted: 1
            }
        );
        assert!(table_from_csv("").is_err());
        assert!(table_from_csv("a,b\n").is_err());
    }

    #[test]
    fn formatting() {
        assert_eq!(fmt_num(1234567.891, 2, true), "1,234,567.89");
        assert_eq!(fmt_num(-1234.0, 0, true), "-1,234");
        assert_eq!(fmt_num(999.0, 2, true), "999.00");
        assert_eq!(fmt_num(-0.001, 2, true), "0.00");
        assert_eq!(fmt_num(12345.0, 0, false), "12345");
        assert_eq!(fmt_time(Duration::from_micros(850)), "850 µs");
        assert_eq!(fmt_time(Duration::from_micros(12_340)), "12.3 ms");
    }

    #[test]
    fn the_component_works_through_its_actions() {
        // As if from the address bar.
        let mut lab = DataLab {
            q: "berlin".into(),
            sort: "nope".into(),
            ..Default::default()
        };
        lab.generate();
        assert!(lab.ready);
        assert_eq!(lab.sort, "");
        assert_eq!(lab.rows_total, "100,000");
        assert!(lab.matching_n > 0 && lab.matching_n < 100_000);
        assert_eq!(lab.rows.len(), PER_PAGE);
        lab.q.clear();
        lab.group = "country".into();
        lab.updated("group");
        assert_eq!(lab.matching_n, 100_000);
        assert!(!lab.groups.is_empty() && lab.groups.len() <= TOP_GROUPS);
        lab.sort_by(6);
        assert_eq!(lab.sort, "amount");
        lab.sort_by(6);
        assert!(lab.desc);
        lab.go(3);
        assert_eq!(lab.time.sort, "cached");
        assert_eq!(lab.time.filter, "cached");
        assert_eq!(lab.showing, "101–150");
        lab.go(100_000);
        assert_eq!(lab.page, 2_000);

        lab.csv_loaded(CsvFile {
            name: "x.csv".into(),
            size: 30.0,
            text: "fruit,price\napple,1\npear,2\napple,3\n".into(),
        });
        assert_eq!(lab.source, "csv");
        assert_eq!(lab.measure, "price");
        assert_eq!(lab.rows.len(), 3);
        lab.group = "fruit".into();
        lab.updated("group");
        assert_eq!(lab.groups[0].name, "apple");
        assert_eq!(lab.groups[0].avg, "2.00");
        lab.csv_loaded(CsvFile {
            name: "bad.csv".into(),
            size: 0.0,
            text: String::new(),
        });
        assert!(lab.problem.contains("empty"));
        lab.use_generated();
        assert_eq!(lab.source, "generated");
        assert_eq!(lab.matching_n, 100_000);
    }

    #[test]
    fn the_template_renders_each_state() {
        let html = |lab: &DataLab| {
            format!(
                "{:?}",
                unscripted_ui::render(lab)
                    .map_err(|_| "render failed")
                    .unwrap()
            )
        };
        let mut lab = DataLab::default();
        assert!(html(&lab).contains("Generating 100,000 rows"));
        lab.group = "status".into();
        lab.generate();
        let page = html(&lab);
        assert!(
            page.contains("100,000 rows")
                && page.contains("By status")
                && page.contains("sort_by(6)"),
            "{page}"
        );
        lab.q = "zzzz".into();
        lab.updated("q");
        assert!(html(&lab).contains("No rows match"));
        lab.csv_loaded(CsvFile {
            name: "<b>x</b>.csv".into(),
            size: 30.0,
            text: "fruit,price\napple,1\n".into(),
        });
        let page = html(&lab);
        assert!(page.contains("never left your machine") && !page.contains("<b>x</b>"));
    }

    /// `cargo test -p components --release -- --nocapture timing` to see real numbers.
    #[test]
    fn timing_on_100k_rows() {
        let t0 = Instant::now();
        let t = generate(GENERATED_ROWS, SEED);
        let generated = t0.elapsed();
        let t1 = Instant::now();
        let order = sorted_order(&t, t.column("company"), false);
        let sorted = t1.elapsed();
        let t2 = Instant::now();
        let rows = filter_rows(
            &t,
            &order,
            &Filters {
                q: "acme",
                equals: None,
                range: Some((6, Some(100.0), None)),
            },
        );
        let filtered = t2.elapsed();
        let t3 = Instant::now();
        let groups = group_rows(&t, &rows, t.column("city").unwrap(), Some(6));
        let grouped = t3.elapsed();
        println!(
            "generate {}, sort {}, filter {}, group {} ({} rows, {} groups)",
            fmt_time(generated),
            fmt_time(sorted),
            fmt_time(filtered),
            fmt_time(grouped),
            rows.len(),
            groups.len()
        );
        assert!(!rows.is_empty());
        // Generous, for debug builds.
        assert!(generated + sorted + filtered + grouped < Duration::from_secs(5));
    }
}
