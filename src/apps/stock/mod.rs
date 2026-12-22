//! Stock: items, where they are, every movement, suppliers and purchase orders.

mod order_pages;
mod orders;
mod pages;
#[cfg(test)]
mod tests;

pub use pages::MENU;

use crate::auth::{Role, User};
use crate::db::{require, Reader, Writer};
use crate::error::{AppError, Result};
use crate::input::{email, required, text};
use crate::money::{self, QUANTITY_DECIMALS};
use crate::{alerts, now_ms, App};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use redb::{ReadableTable, TableDefinition};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;

const ITEMS: &str = "stock_items";
const PLACES: &str = "stock_places";
const SUPPLIERS: &str = "stock_suppliers";
/// (item, place) -> how many are there
const LEVELS: TableDefinition<(u64, u64), i64> = TableDefinition::new("stock_levels");
/// (item, movement) -> JSON
const MOVES: TableDefinition<(u64, u64), &[u8]> = TableDefinition::new("stock_moves");
/// The name of the place that is made when there is none yet.
const FIRST_PLACE: &str = "Storeroom";
const MOST_IMPORTED: usize = 5000;

/// How many, in thousandths, so half a metre is exact.
type Quantity = i64;
const LARGEST: Quantity = 1_000_000_000_000;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Item {
    #[serde(default)]
    id: u64,
    name: String,
    /// The part number. No two items share one.
    #[serde(default)]
    code: String,
    #[serde(default)]
    group: String,
    /// "pcs", "m" or "kg".
    #[serde(default)]
    unit: String,
    /// Warn when there are fewer. 0 is never.
    #[serde(default)]
    minimum: Quantity,
    #[serde(default)]
    supplier: Option<u64>,
    #[serde(default)]
    supplier_code: String,
    /// What one costs, in the smallest unit of the currency.
    #[serde(default)]
    price: i64,
    #[serde(default)]
    notes: String,
    /// What one of these is built from.
    #[serde(default)]
    parts: Vec<Part>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Part {
    item: u64,
    quantity: Quantity,
}

/// A place where things are kept.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Place {
    #[serde(default)]
    id: u64,
    name: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Supplier {
    #[serde(default)]
    id: u64,
    name: String,
    #[serde(default)]
    email: String,
    #[serde(default)]
    phone: String,
    #[serde(default)]
    notes: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Added,
    Taken,
    Counted,
    Moved,
    Received,
    /// Used to build something.
    Used,
    Built,
}

impl Kind {
    fn name(self) -> &'static str {
        match self {
            Kind::Added => "Added",
            Kind::Taken => "Taken",
            Kind::Counted => "Counted",
            Kind::Moved => "Moved",
            Kind::Received => "Received",
            Kind::Used => "Used to build",
            Kind::Built => "Built",
        }
    }
}

/// One change of the stock. They are never edited.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Move {
    kind: Kind,
    /// The name, because the place may be gone later.
    place: String,
    change: Quantity,
    /// How many are at this place afterwards.
    after: Quantity,
    note: String,
    by: String,
    at: u64,
}

pub fn create_tables(w: &Writer) -> Result<()> {
    w.0.open_table(LEVELS)?;
    w.0.open_table(MOVES)?;
    Ok(())
}

/// How many there are, for every item and place.
struct Levels(HashMap<u64, Vec<(u64, Quantity)>>);

impl Levels {
    fn collect(table: &impl ReadableTable<(u64, u64), i64>) -> Result<Self> {
        let mut all: HashMap<u64, Vec<(u64, Quantity)>> = HashMap::new();
        for row in table.iter()? {
            let (key, count) = row?;
            let (item, place) = key.value();
            all.entry(item).or_default().push((place, count.value()));
        }
        Ok(Self(all))
    }

    fn read(r: &Reader) -> Result<Self> {
        Self::collect(&r.0.open_table(LEVELS)?)
    }

    fn places(&self, item: u64) -> &[(u64, Quantity)] {
        self.0.get(&item).map_or(&[], Vec::as_slice)
    }

    fn total(&self, item: u64) -> Quantity {
        self.places(item).iter().map(|p| p.1).sum()
    }
}

fn is_low(item: &Item, total: Quantity) -> bool {
    item.minimum > 0 && total < item.minimum
}

/// "12 pcs" or "0.5 m"
fn amount_text(quantity: Quantity, unit: &str) -> String {
    format!("{} {unit}", money::short(quantity, QUANTITY_DECIMALS)).trim_end().to_owned()
}

fn parse_quantity(text: &str, label: &str) -> Result<Quantity> {
    let quantity = money::parse(text, QUANTITY_DECIMALS).filter(|q| *q < LARGEST);
    quantity.ok_or_else(|| AppError::invalid(format!("{label} must be a number like 12 or 0.5, without commas")))
}

/// Oldest first.
fn moves(r: &Reader, item: u64) -> Result<Vec<Move>> {
    r.0.open_table(MOVES)?.range((item, 0)..=(item, u64::MAX))?.map(|row| Ok(serde_json::from_slice(row?.1.value())?)).collect()
}

/// 0 is "the only place", which is made when there is none yet.
fn place_for(w: &Writer, id: u64) -> Result<Place> {
    if id != 0 {
        return require(w.get(PLACES, id)?, "Place");
    }
    let mut places: Vec<Place> = w.list(PLACES)?;
    match places.len() {
        0 => {
            let place = Place { id: w.next_id(PLACES)?, name: FIRST_PLACE.into() };
            w.put(PLACES, place.id, &place)?;
            Ok(place)
        }
        1 => Ok(places.remove(0)),
        _ => Err(AppError::invalid("Choose a place")),
    }
}

/// The only way stock changes. Returns the warning to send if the item just ran low.
struct Change<'a> {
    kind: Kind,
    quantity: Quantity,
    note: &'a str,
    by: &'a str,
}

fn apply(w: &Writer, item: &Item, place: &Place, change: Change) -> Result<Option<String>> {
    let mut levels = w.0.open_table(LEVELS)?;
    let before = levels.get((item.id, place.id))?.map_or(0, |v| v.value());
    let total: Quantity = levels.range((item.id, 0)..=(item.id, u64::MAX))?.map(|row| Ok(row?.1.value())).sum::<Result<Quantity>>()?;
    let after = before + change.quantity;
    if after < 0 {
        return Err(AppError::invalid(format!("There are only {} of {} in {}. If that's wrong, count them first", amount_text(before, &item.unit), item.name, place.name)));
    }
    if after >= LARGEST {
        return Err(AppError::invalid("That is too many"));
    }
    if after == 0 { levels.remove((item.id, place.id))?; } else { levels.insert((item.id, place.id), after)?; }
    let entry = Move { kind: change.kind, place: place.name.clone(), change: change.quantity, after, note: change.note.to_owned(), by: change.by.to_owned(), at: now_ms() };
    w.0.open_table(MOVES)?.insert((item.id, w.next_id("stock_moves")?), serde_json::to_vec(&entry)?.as_slice())?;
    let now = total + change.quantity;
    let ran_low = is_low(item, now) && !is_low(item, total);
    Ok(ran_low.then(|| format!("{} is running low: {} left, the minimum is {}.", item.name, amount_text(now, &item.unit), amount_text(item.minimum, &item.unit))))
}

fn warn(app: &App, warnings: impl IntoIterator<Item = String>) {
    for warning in warnings {
        alerts::send(app, "stock_low", warning);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Action {
    Add,
    Take,
    Count,
    Move,
}

#[derive(Debug, Clone, Deserialize)]
struct Booking {
    action: Action,
    quantity: Quantity,
    #[serde(default)]
    place: u64,
    /// Where it goes, for a move.
    #[serde(default)]
    to: u64,
    #[serde(default)]
    note: String,
}

fn book(app: &App, user: &User, id: u64, booking: Booking) -> Result<Quantity> {
    user.need(Role::Editor)?;
    let note = text(&booking.note, "Note", 200)?;
    if !(0..LARGEST).contains(&booking.quantity) || (booking.quantity == 0 && booking.action != Action::Count) {
        return Err(AppError::invalid("Enter how many"));
    }
    let (total, warning) = app.db.write(|w| {
        let item: Item = require(w.get(ITEMS, id)?, "Item")?;
        let place = place_for(w, booking.place)?;
        let change = |kind, quantity| Change { kind, quantity, note: &note, by: &user.name };
        let warning = match booking.action {
            Action::Add => apply(w, &item, &place, change(Kind::Added, booking.quantity))?,
            Action::Take => apply(w, &item, &place, change(Kind::Taken, -booking.quantity))?,
            Action::Count => {
                let before = w.0.open_table(LEVELS)?.get((id, place.id))?.map_or(0, |v| v.value());
                apply(w, &item, &place, change(Kind::Counted, booking.quantity - before))?
            }
            Action::Move => {
                let to: Place = require(w.get(PLACES, booking.to)?, "Place")?;
                if to.id == place.id {
                    return Err(AppError::invalid("Choose two different places"));
                }
                // The total stays the same, so this is no reason to warn.
                apply(w, &item, &place, change(Kind::Moved, -booking.quantity))?;
                apply(w, &item, &to, change(Kind::Moved, booking.quantity))?;
                None
            }
        };
        let total = Levels::collect(&w.0.open_table(LEVELS)?)?.total(id);
        Ok((total, warning))
    })?;
    warn(app, warning);
    Ok(total)
}

/// `id` is 0 for a new item. The parts list is changed on its own.
fn save_item(app: &App, user: &User, id: u64, new: Item) -> Result<Item> {
    user.need(Role::Editor)?;
    let clean = clean_item(new)?;
    app.db.write(|w| {
        if clean.supplier.is_some_and(|s| !matches!(w.get::<Supplier>(SUPPLIERS, s), Ok(Some(_)))) {
            return Err(AppError::invalid("This supplier doesn't exist any more"));
        }
        let parts = if id == 0 { vec![] } else { require(w.get::<Item>(ITEMS, id)?, "Item")?.parts };
        put_item(w, Item { id, parts, ..clean })
    })
}

fn clean_item(new: Item) -> Result<Item> {
    if !(0..LARGEST).contains(&new.minimum) || !(0..LARGEST).contains(&new.price) {
        return Err(AppError::invalid("The minimum and the price can't be below zero"));
    }
    let unit = text(&new.unit, "Unit", 12)?;
    Ok(Item {
        name: required(&new.name, "Name", 120)?, code: text(&new.code, "Part number", 60)?, group: text(&new.group, "Group", 60)?,
        unit: if unit.is_empty() { "pcs".into() } else { unit }, supplier_code: text(&new.supplier_code, "Supplier's number", 60)?, notes: text(&new.notes, "Notes", 2000)?, ..new
    })
}

/// Numbers new items, and gives those without a part number one of their own.
fn put_item(w: &Writer, mut item: Item) -> Result<Item> {
    let all: Vec<Item> = w.list(ITEMS)?;
    let is_used = |code: &str, id: u64| all.iter().any(|i| i.id != id && i.code.eq_ignore_ascii_case(code));
    if is_used(&item.code, item.id) && !item.code.is_empty() {
        return Err(AppError::invalid(format!("Another item already has the number {}", item.code)));
    }
    if item.id == 0 {
        item.id = w.next_id(ITEMS)?;
    }
    if item.code.is_empty() {
        item.code = (item.id..).map(|n| format!("P-{n:04}")).find(|c| !is_used(c, item.id)).unwrap_or_default();
    }
    w.put(ITEMS, item.id, &item)?;
    Ok(item)
}

fn remove_item(app: &App, user: &User, id: u64) -> Result<()> {
    user.need(Role::Editor)?;
    app.db.write(|w| {
        if let Some(product) = w.list::<Item>(ITEMS)?.iter().find(|i| i.parts.iter().any(|p| p.item == id)) {
            return Err(AppError::conflict(format!("{} is built from this item. Change its parts list first", product.name)));
        }
        if orders::has_open(w, |o| o.lines.iter().any(|l| l.item == id))? {
            return Err(AppError::conflict("This item is on an open order"));
        }
        require(w.delete(ITEMS, id)?.then_some(()), "Item")?;
        w.0.open_table(LEVELS)?.retain_in((id, 0)..=(id, u64::MAX), |_, _| false)?;
        w.0.open_table(MOVES)?.retain_in((id, 0)..=(id, u64::MAX), |_, _| false)?;
        Ok(())
    })
}

/// Sets how many of `part` one of these needs. 0 takes it off the list.
fn set_part(app: &App, user: &User, id: u64, part: &Part) -> Result<Item> {
    user.need(Role::Editor)?;
    if !(0..LARGEST).contains(&part.quantity) {
        return Err(AppError::invalid("Enter how many"));
    }
    app.db.write(|w| {
        let mut item: Item = require(w.get(ITEMS, id)?, "Item")?;
        if part.item == id {
            return Err(AppError::invalid("An item can't be a part of itself"));
        }
        item.parts.retain(|p| p.item != part.item);
        if part.quantity > 0 {
            require(w.get::<Item>(ITEMS, part.item)?, "Part")?;
            item.parts.push(part.clone());
        }
        w.put(ITEMS, id, &item)?;
        Ok(item)
    })
}

#[derive(Debug, Clone, Deserialize)]
struct Build {
    /// Whole products only.
    count: u32,
    #[serde(default)]
    place: u64,
    #[serde(default)]
    note: String,
}

/// Takes the parts and adds the product, all at one place. All of it happens, or nothing.
fn build(app: &App, user: &User, id: u64, build: &Build) -> Result<()> {
    user.need(Role::Editor)?;
    let note = text(&build.note, "Note", 200)?;
    if !(1..=100_000).contains(&build.count) {
        return Err(AppError::invalid("Enter how many to build"));
    }
    let warnings = app.db.write(|w| {
        let product: Item = require(w.get(ITEMS, id)?, "Item")?;
        if product.parts.is_empty() {
            return Err(AppError::invalid("Add the parts first"));
        }
        let place = place_for(w, build.place)?;
        let levels = Levels::collect(&w.0.open_table(LEVELS)?)?;
        let (mut parts, mut missing) = (Vec::new(), Vec::new());
        for part in &product.parts {
            let item: Item = require(w.get(ITEMS, part.item)?, "Part")?;
            let needed = part.quantity.checked_mul(i64::from(build.count)).filter(|n| *n < LARGEST).ok_or_else(|| AppError::invalid("That is too many"))?;
            let there = levels.places(item.id).iter().find(|l| l.0 == place.id).map_or(0, |l| l.1);
            if there < needed {
                missing.push(format!("{} {}", amount_text(needed - there, &item.unit), item.name));
            }
            parts.push((item, needed));
        }
        if !missing.is_empty() {
            return Err(AppError::invalid(format!("Missing in {}: {}", place.name, missing.join(", "))));
        }
        let mut warnings = Vec::new();
        for (item, needed) in &parts {
            let note = format!("{} × {}", build.count, product.name);
            warnings.extend(apply(w, item, &place, Change { kind: Kind::Used, quantity: -needed, note: &note, by: &user.name })?);
        }
        let quantity = i64::from(build.count) * 10_i64.pow(QUANTITY_DECIMALS);
        apply(w, &product, &place, Change { kind: Kind::Built, quantity, note: &note, by: &user.name })?;
        Ok(warnings)
    })?;
    warn(app, warnings);
    Ok(())
}

/// How many could be built at the place that has the most of the parts.
fn buildable(item: &Item, levels: &Levels) -> Option<i64> {
    let first = item.parts.first()?;
    let at = |place: u64, part: &Part| levels.places(part.item).iter().find(|l| l.0 == place).map_or(0, |l| l.1) / part.quantity.max(1);
    Some(levels.places(first.item).iter().filter_map(|(place, _)| item.parts.iter().map(|p| at(*place, p)).min()).max().unwrap_or(0))
}

/// `id` is 0 for a new place.
fn save_place(app: &App, user: &User, id: u64, name: &str) -> Result<Place> {
    user.need(Role::Editor)?;
    let name = required(name, "Name", 60)?;
    app.db.write(|w| {
        let places: Vec<Place> = w.list(PLACES)?;
        if places.iter().any(|p| p.id != id && p.name.eq_ignore_ascii_case(&name)) {
            return Err(AppError::invalid("There is already a place with this name"));
        }
        if id != 0 {
            require(places.iter().find(|p| p.id == id), "Place")?;
        }
        let place = Place { id: if id == 0 { w.next_id(PLACES)? } else { id }, name };
        w.put(PLACES, place.id, &place)?;
        Ok(place)
    })
}

fn remove_place(app: &App, user: &User, id: u64) -> Result<()> {
    user.need(Role::Editor)?;
    app.db.write(|w| {
        if Levels::collect(&w.0.open_table(LEVELS)?)?.0.values().flatten().any(|l| l.0 == id) {
            return Err(AppError::conflict("There are still things in this place. Move them first"));
        }
        require(w.delete(PLACES, id)?.then_some(()), "Place")
    })
}

/// `id` is 0 for a new supplier.
fn save_supplier(app: &App, user: &User, id: u64, new: &Supplier) -> Result<Supplier> {
    user.need(Role::Editor)?;
    let mut supplier = Supplier {
        id, name: required(&new.name, "Name", 120)?, email: email(&new.email)?, phone: text(&new.phone, "Phone", 50)?, notes: text(&new.notes, "Notes", 2000)?,
    };
    app.db.write(|w| {
        if id == 0 {
            supplier.id = w.next_id(SUPPLIERS)?;
        } else {
            require(w.get::<Supplier>(SUPPLIERS, id)?, "Supplier")?;
        }
        w.put(SUPPLIERS, supplier.id, &supplier)?;
        Ok(supplier)
    })
}

fn remove_supplier(app: &App, user: &User, id: u64) -> Result<()> {
    user.need(Role::Editor)?;
    app.db.write(|w| {
        if orders::has_open(w, |o| o.supplier == id)? {
            return Err(AppError::conflict("There is an open order with this supplier"));
        }
        require(w.delete(SUPPLIERS, id)?.then_some(()), "Supplier")?;
        for mut item in w.list::<Item>(ITEMS)?.into_iter().filter(|i| i.supplier == Some(id)) {
            item.supplier = None;
            w.put(ITEMS, item.id, &item)?;
        }
        Ok(())
    })
}

/// Reads rows copied from a spreadsheet: name, part number, how many, unit, minimum, place.
/// Known part numbers are counted again. One wrong row stops everything.
fn import(app: &App, user: &User, rows: &str) -> Result<usize> {
    user.need(Role::Editor)?;
    let rows: Vec<&str> = rows.lines().filter(|l| !l.trim().is_empty()).collect();
    if rows.is_empty() || rows.len() > MOST_IMPORTED {
        return Err(AppError::invalid(format!("Paste 1 to {MOST_IMPORTED} rows")));
    }
    let (count, warnings) = app.db.write(|w| {
        let mut known: HashMap<String, Item> = w.list::<Item>(ITEMS)?.into_iter().map(|i| (i.code.to_lowercase(), i)).collect();
        let mut places: HashMap<String, Place> = w.list::<Place>(PLACES)?.into_iter().map(|p| (p.name.to_lowercase(), p)).collect();
        let mut warnings = Vec::new();
        for (n, row) in rows.iter().enumerate() {
            let in_row = |e: AppError| AppError::new(e.status, format!("Row {}: {}", n + 1, e.message));
            let cells: Vec<&str> = row.split(if row.contains('\t') { '\t' } else { ';' }).map(str::trim).collect();
            let cell = |i: usize| cells.get(i).copied().unwrap_or("");
            let number = |i: usize, label: &str| if cell(i).is_empty() { Ok(0) } else { parse_quantity(cell(i), label).and_then(|q| if q < 0 { Err(AppError::invalid(format!("{label} can't be below zero"))) } else { Ok(q) }) };
            let (quantity, minimum) = (number(2, "How many").map_err(in_row)?, number(4, "Minimum").map_err(in_row)?);
            let item = match known.get(&cell(1).to_lowercase()).filter(|_| !cell(1).is_empty()) {
                Some(item) => item.clone(),
                None => {
                    let new = clean_item(Item { name: cell(0).into(), code: cell(1).into(), unit: cell(3).into(), minimum, ..Item::default() }).map_err(in_row)?;
                    put_item(w, new).map_err(in_row)?
                }
            };
            known.insert(item.code.to_lowercase(), item.clone());
            let place = match (cell(5), places.get(&cell(5).to_lowercase())) {
                ("", _) => place_for(w, 0).map_err(in_row)?,
                (_, Some(place)) => place.clone(),
                (name, None) => {
                    let place = Place { id: w.next_id(PLACES)?, name: required(name, "Place", 60).map_err(in_row)? };
                    w.put(PLACES, place.id, &place)?;
                    place
                }
            };
            places.insert(place.name.to_lowercase(), place.clone());
            let before = w.0.open_table(LEVELS)?.get((item.id, place.id))?.map_or(0, |v| v.value());
            if quantity != before {
                warnings.extend(apply(w, &item, &place, Change { kind: Kind::Counted, quantity: quantity - before, note: "Imported", by: &user.name }).map_err(in_row)?);
            }
        }
        Ok((rows.len(), warnings))
    })?;
    // A long list would fill the channel, and the page shows it anyway.
    warn(app, warnings.into_iter().take(5));
    Ok(count)
}

async fn api_list(State(app): State<App>, _: User) -> Result<Json<Vec<Value>>> {
    app.db.read(|r| {
        let levels = Levels::read(r)?;
        Ok(Json(r.list::<Item>(ITEMS)?.iter().map(|i| json!({ "item": i, "total": levels.total(i.id) })).collect()))
    })
}

async fn api_show(State(app): State<App>, _: User, Path(id): Path<u64>) -> Result<Json<Value>> {
    app.db.read(|r| {
        let (item, levels) = (require(r.get::<Item>(ITEMS, id)?, "Item")?, Levels::read(r)?);
        let places: Vec<Value> = levels.places(id).iter().map(|(place, quantity)| json!({ "place": place, "quantity": quantity })).collect();
        Ok(Json(json!({ "item": item, "total": levels.total(id), "places": places, "moves": moves(r, id)? })))
    })
}

async fn api_add(State(app): State<App>, user: User, Json(new): Json<Item>) -> Result<Json<Item>> {
    save_item(&app, &user, 0, new).map(Json)
}

async fn api_set(State(app): State<App>, user: User, Path(id): Path<u64>, Json(new): Json<Item>) -> Result<Json<Item>> {
    save_item(&app, &user, id, new).map(Json)
}

async fn api_remove(State(app): State<App>, user: User, Path(id): Path<u64>) -> Result<Json<Value>> {
    remove_item(&app, &user, id)?;
    Ok(Json(json!({ "deleted": id })))
}

async fn api_book(State(app): State<App>, user: User, Path(id): Path<u64>, Json(booking): Json<Booking>) -> Result<Json<Value>> {
    Ok(Json(json!({ "total": book(&app, &user, id, booking)? })))
}

async fn api_part(State(app): State<App>, user: User, Path(id): Path<u64>, Json(part): Json<Part>) -> Result<Json<Item>> {
    set_part(&app, &user, id, &part).map(Json)
}

async fn api_build(State(app): State<App>, user: User, Path(id): Path<u64>, Json(new): Json<Build>) -> Result<Json<Value>> {
    build(&app, &user, id, &new)?;
    Ok(Json(json!({ "built": new.count })))
}

async fn api_places(State(app): State<App>, _: User) -> Result<Json<Vec<Place>>> {
    app.db.read(|r| r.list(PLACES)).map(Json)
}

async fn api_add_place(State(app): State<App>, user: User, Json(new): Json<Place>) -> Result<Json<Place>> {
    save_place(&app, &user, 0, &new.name).map(Json)
}

async fn api_set_place(State(app): State<App>, user: User, Path(id): Path<u64>, Json(new): Json<Place>) -> Result<Json<Place>> {
    save_place(&app, &user, id, &new.name).map(Json)
}

async fn api_remove_place(State(app): State<App>, user: User, Path(id): Path<u64>) -> Result<Json<Value>> {
    remove_place(&app, &user, id)?;
    Ok(Json(json!({ "deleted": id })))
}

async fn api_suppliers(State(app): State<App>, _: User) -> Result<Json<Vec<Supplier>>> {
    app.db.read(|r| r.list(SUPPLIERS)).map(Json)
}

async fn api_add_supplier(State(app): State<App>, user: User, Json(new): Json<Supplier>) -> Result<Json<Supplier>> {
    save_supplier(&app, &user, 0, &new).map(Json)
}

async fn api_set_supplier(State(app): State<App>, user: User, Path(id): Path<u64>, Json(new): Json<Supplier>) -> Result<Json<Supplier>> {
    save_supplier(&app, &user, id, &new).map(Json)
}

async fn api_remove_supplier(State(app): State<App>, user: User, Path(id): Path<u64>) -> Result<Json<Value>> {
    remove_supplier(&app, &user, id)?;
    Ok(Json(json!({ "deleted": id })))
}

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/stock", get(api_list).post(api_add))
        .route("/api/stock/{id}", get(api_show).put(api_set).delete(api_remove))
        .route("/api/stock/{id}/book", post(api_book))
        .route("/api/stock/{id}/parts", put(api_part))
        .route("/api/stock/{id}/build", post(api_build))
        .route("/api/stock/places", get(api_places).post(api_add_place))
        .route("/api/stock/places/{id}", put(api_set_place).delete(api_remove_place))
        .route("/api/stock/suppliers", get(api_suppliers).post(api_add_supplier))
        .route("/api/stock/suppliers/{id}", put(api_set_supplier).delete(api_remove_supplier))
        .merge(orders::routes())
        .merge(pages::routes())
        .merge(order_pages::routes())
}
