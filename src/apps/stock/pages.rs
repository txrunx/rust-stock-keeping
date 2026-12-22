//! Pages for the stock: the list, one item, labels, places and suppliers.

use super::orders::{on_order, suggestion};
use super::*;
use crate::clock::time;
use crate::export::{csv_file, Cell::{Plain, Text}};
use crate::input::{search_box, select_id};
use crate::qr;
use crate::ui::{badge, confirm, error_text, field, heading, site, stat, textarea, Page, PageResult, Visitor};
use axum::extract::Query;
use axum::http::{header, HeaderMap};
use axum::response::{IntoResponse, Redirect, Response};
use axum::Form;
use maud::{html, Markup};

pub const MENU: [(&str, &str, Role); 2] = [("/stock", "Stock", Role::Viewer), ("/orders", "Orders", Role::Viewer)];
const MOST_SHOWN: usize = 300;
const MOST_MOVES: usize = 100;

fn page(title: &str) -> Page<'_> {
    Page { title, current: "/stock", refresh_secs: None }
}

/// The choice of a place, or nothing to choose while there is only one.
pub fn place_select(label: &str, name: &str, places: &[Place], chosen: u64) -> Markup {
    let options: Vec<(u64, String)> = places.iter().map(|p| (p.id, p.name.clone())).collect();
    html! { @if options.len() > 1 { (select_id(label, name, "Choose…", &options, chosen)) } }
}

#[derive(Deserialize)]
struct Filter {
    #[serde(default)]
    q: String,
    #[serde(default)]
    show: String,
}

async fn list_page(State(app): State<App>, Visitor(user): Visitor, Query(filter): Query<Filter>) -> PageResult {
    let (items, levels, orders) = app.db.read(|r| Ok((r.list::<Item>(ITEMS)?, Levels::read(r)?, orders::all(r)?)))?;
    let edits = user.role >= Role::Editor;
    let coming = on_order(&orders);
    let currency = &app.config.stock.currency;
    let value: i128 = items.iter().map(|i| i128::from(i.price) * i128::from(levels.total(i.id))).sum();
    let low = items.iter().filter(|i| is_low(i, levels.total(i.id))).count();
    let words: Vec<String> = filter.q.to_lowercase().split_whitespace().map(str::to_owned).collect();
    let mut shown: Vec<&Item> = items.iter().filter(|i| {
        let all = format!("{} {} {} {}", i.name, i.code, i.group, i.supplier_code).to_lowercase();
        words.iter().all(|w| all.contains(w)) && (filter.show != "low" || is_low(i, levels.total(i.id)))
    }).collect();
    shown.sort_by_key(|i| (i.group.to_lowercase(), i.name.to_lowercase()));
    let total = shown.len();
    let actions = html! { div class="row" {
        a class="btn" href="/stock/places" { "Places" } a class="btn" href="/stock/suppliers" { "Suppliers" }
        @if edits { a class="btn primary" href="/stock/new" { "Add an item" } }
    } };
    Ok(page("Stock").show(&app, &user, html! {
        (heading("Stock", "What you have, and where it is", actions))
        @if items.is_empty() {
            div class="card empty" { h2 { "Nothing in stock yet" } p class="muted" { "Add items one by one, or paste a whole list from a spreadsheet." }
                @if edits { a class="btn primary" href="/stock/import" { "Paste a list" } } }
        } @else {
            div class="stats" { (stat("Items", &items.len().to_string())) (stat("Running low", &low.to_string()))
                (stat("Value of the stock", &money::show(i64::try_from(money::divide(value, 1000)).unwrap_or(i64::MAX), currency))) }
            (search_box("Name, part number or group", &filter.q))
            div class="row between" {
                div class="tabs" role="group" aria-label="Which items" {
                    a href="/stock" aria-current=[(filter.show != "low").then_some("true")] { "All" }
                    a href="/stock?show=low" aria-current=[(filter.show == "low").then_some("true")] { "Running low" }
                }
                div class="row" { a class="btn" href="/stock/labels" { "Labels" } @if edits { a class="btn" href="/stock/import" { "Paste a list" } } a class="btn" href="/stock/export.csv" { "Download (CSV)" } }
            }
            div class="card scroll" { @if shown.is_empty() { p class="muted" { "Nothing found." } } @else { table {
                thead { tr { th { "Item" } th class="num" { "In stock" } th class="num" { "Minimum" } th class="num" { "Ordered" } } }
                tbody { @for i in shown.iter().take(MOST_SHOWN) { @let have = levels.total(i.id); tr {
                    td { a href={ "/stock/" (i.id) } { (i.name) } div class="muted small" { (i.code) @if !i.group.is_empty() { ", " (i.group) } } }
                    td class="num" { @if is_low(i, have) { (badge("down", "!", &amount_text(have, &i.unit))) } @else { (amount_text(have, &i.unit)) } }
                    td class="num" { @if i.minimum > 0 { (amount_text(i.minimum, &i.unit)) } }
                    td class="num" { @if let Some(n) = coming.get(&i.id).filter(|n| **n > 0) { (amount_text(*n, &i.unit)) } }
                } } }
            } } }
            @if total > MOST_SHOWN { p class="muted small" { "These are " (MOST_SHOWN) " of " (total) ". Search to see the others." } }
        }
    }))
}

/// `typed` keeps the form after a mistake.
fn item_page(app: &App, user: &User, id: u64, typed: &BookForm, error: &str, build_error: &str) -> PageResult {
    let (item, items, levels, places, moves, supplier, orders) = app.db.read(|r| {
        let item: Item = require(r.get(ITEMS, id)?, "Item")?;
        let supplier: Option<Supplier> = item.supplier.map_or(Ok(None), |s| r.get(SUPPLIERS, s))?;
        Ok((item, r.list::<Item>(ITEMS)?, Levels::read(r)?, r.list::<Place>(PLACES)?, moves(r, id)?, supplier, orders::all(r)?))
    })?;
    let here = format!("/stock/{id}");
    let edits = user.role >= Role::Editor;
    let have = levels.total(id);
    let coming = on_order(&orders).get(&id).copied().unwrap_or(0);
    let find = |id: u64| items.iter().find(|i| i.id == id);
    let used_in: Vec<&Item> = items.iter().filter(|i| i.parts.iter().any(|p| p.item == id)).collect();
    let others: Vec<(u64, String)> = items.iter().filter(|i| i.id != id).map(|i| (i.id, format!("{} ({})", i.name, i.code))).collect();
    let first = levels.places(id).first().map_or(0, |p| p.0);
    let chosen = typed.place.parse().unwrap_or(first);
    let actions = html! { div class="row" { a class="btn" href={ "/stock/labels?item=" (id) } { "Label" } @if edits { a class="btn" href={ (here) "/edit" } { "Edit" } } } };
    Ok(page(&item.name).show(app, user, html! {
        (heading(&item.name, &item.code, actions))
        div class="stats" {
            div class="card" { p class="muted small" { "In stock" } p class="stat" { (amount_text(have, &item.unit)) } @if is_low(&item, have) { (badge("down", "!", "Running low")) } }
            (stat("Minimum", &if item.minimum > 0 { amount_text(item.minimum, &item.unit) } else { "None".into() }))
            (stat("Ordered", &amount_text(coming, &item.unit)))
            @if let Some(n) = buildable(&item, &levels) { (stat("Can be built now", &n.to_string())) }
        }
        div class="beside" {
            div {
                @if edits { div class="card" { h2 { "Take or add" }
                    form method="post" action={ (here) "/book" } {
                        div class="pair" { (field("How many", "quantity", &typed.quantity).hint(&item.unit)) (field("Note", "note", &typed.note).hint("Like the job").optional()) }
                        (place_select("Place", "place", &places, chosen))
                        (error_text(error))
                        div class="row" {
                            button class="btn primary" name="action" value="take" { "Take" }
                            button class="btn" name="action" value="add" { "Add" }
                            button class="btn" name="action" value="count" { "This is the count" }
                        }
                        @if places.len() > 1 { details { summary { "Move to another place" } (place_select("Where to", "to", &places, 0)) button class="btn" name="action" value="move" { "Move" } } }
                    }
                } }
                div class="card" { h2 { "History" }
                    @if moves.is_empty() { p class="muted" { "Nothing yet." } }
                    @else { div class="scroll" { table { tbody { @for m in moves.iter().rev().take(MOST_MOVES) { tr {
                        td { (m.kind.name()) @if !m.note.is_empty() { ": " (m.note) } div class="muted small" { (time(&app.config, m.at)) ", " (m.by) } }
                        td class="num" { b { @if m.change > 0 { "+" } (money::short(m.change, QUANTITY_DECIMALS)) } div class="muted small" { (money::short(m.after, QUANTITY_DECIMALS)) " in " (m.place) } }
                    } } } } }
                    @if moves.len() > MOST_MOVES { p class="muted small" { "The last " (MOST_MOVES) " of " (moves.len()) "." } } }
                }
            }
            div {
                div class="card" { dl class="facts" {
                    @for (place, count) in levels.places(id) { dt { (places.iter().find(|p| p.id == *place).map_or("", |p| &p.name)) } dd { (amount_text(*count, &item.unit)) } }
                    @if !item.group.is_empty() { dt { "Group" } dd { (item.group) } }
                    @if let Some(s) = &supplier { dt { "Supplier" } dd { (s.name) } }
                    @if !item.supplier_code.is_empty() { dt { "Their number" } dd { (item.supplier_code) } }
                    @if item.price > 0 { dt { "Price" } dd { (money::show(item.price, &app.config.stock.currency)) " per " (item.unit) } }
                } @if !item.notes.is_empty() { br; p class="pre small" { (item.notes) } } }
                div class="card" { h2 { "Built from" }
                    @if item.parts.is_empty() { p class="muted small" { "If you make this item yourself, list its parts here. Building it then takes them from the stock." } }
                    @for p in &item.parts { @if let Some(part) = find(p.item) {
                        form method="post" action={ (here) "/parts" } { p { (amount_text(p.quantity, &part.unit)) " " a href={ "/stock/" (part.id) } { (part.name) }
                            @if edits { input type="hidden" name="item" value=(part.id); input type="hidden" name="quantity" value="0"; " " button class="link small" { "Remove" } } } }
                    } }
                    @if edits { br;
                        @if !item.parts.is_empty() { form method="post" action={ (here) "/build" } {
                            (field("Build", "count", "1").number(1, 100_000)) (place_select("Place", "place", &places, first)) (error_text(build_error)) button class="btn primary" { "Build" } } br; }
                        details { summary { "Add a part" } form method="post" action={ (here) "/parts" } {
                            (select_id("Part", "item", "Choose…", &others, 0)) (field("How many for one", "quantity", "")) button class="btn" { "Add" } } }
                    }
                }
                @if !used_in.is_empty() { div class="card" { h2 { "Used in" } @for i in &used_in { p { a href={ "/stock/" (i.id) } { (i.name) } } } } }
            }
        }
    }))
}

async fn show_page(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult {
    item_page(&app, &user, id, &BookForm::default(), "", "")
}

#[derive(Deserialize, Default)]
#[serde(default)]
struct BookForm {
    action: String,
    quantity: String,
    place: String,
    to: String,
    note: String,
}

impl BookForm {
    fn read(&self) -> Result<Booking> {
        let action = match self.action.as_str() {
            "add" => Action::Add,
            "take" => Action::Take,
            "count" => Action::Count,
            "move" => Action::Move,
            _ => return Err(AppError::invalid("Choose what to do")),
        };
        let id = |text: &str| text.parse().unwrap_or(0);
        Ok(Booking { action, quantity: parse_quantity(&self.quantity, "How many")?, place: id(&self.place), to: id(&self.to), note: self.note.clone() })
    }
}

async fn book_send(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>, Form(form): Form<BookForm>) -> PageResult<Response> {
    Ok(match form.read().and_then(|b| book(&app, &user, id, b)) {
        Ok(_) => Redirect::to(&format!("/stock/{id}")).into_response(),
        Err(e) if e.status == StatusCode::UNPROCESSABLE_ENTITY => (e.status, item_page(&app, &user, id, &form, &e.message, "")?).into_response(),
        Err(e) => return Err(e.into()),
    })
}

#[derive(Deserialize)]
struct PartForm {
    item: u64,
    quantity: String,
}

async fn part_send(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>, Form(form): Form<PartForm>) -> PageResult<Redirect> {
    set_part(&app, &user, id, &Part { item: form.item, quantity: parse_quantity(&form.quantity, "How many")? })?;
    Ok(Redirect::to(&format!("/stock/{id}")))
}

async fn build_send(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>, Form(form): Form<Build>) -> PageResult<Response> {
    Ok(match build(&app, &user, id, &form) {
        Ok(()) => Redirect::to(&format!("/stock/{id}")).into_response(),
        Err(e) if e.status == StatusCode::UNPROCESSABLE_ENTITY => (e.status, item_page(&app, &user, id, &BookForm::default(), "", &e.message)?).into_response(),
        Err(e) => return Err(e.into()),
    })
}

#[derive(Deserialize, Default, Clone)]
#[serde(default)]
struct ItemForm {
    name: String,
    code: String,
    group: String,
    unit: String,
    minimum: String,
    supplier: u64,
    supplier_code: String,
    price: String,
    notes: String,
}

impl ItemForm {
    fn of(i: &Item, currency: &str) -> Self {
        Self {
            name: i.name.clone(), code: i.code.clone(), group: i.group.clone(), unit: i.unit.clone(), minimum: money::short(i.minimum, QUANTITY_DECIMALS), supplier: i.supplier.unwrap_or(0),
            supplier_code: i.supplier_code.clone(), price: money::plain(i.price, money::decimals(currency).unwrap_or(2)), notes: i.notes.clone(),
        }
    }

    fn read(&self, currency: &str) -> Result<Item> {
        let form = self.clone();
        let zero = |text: &str| if text.trim().is_empty() { "0".to_owned() } else { text.to_owned() };
        Ok(Item {
            name: form.name, code: form.code, group: form.group, unit: form.unit, supplier_code: form.supplier_code, notes: form.notes, supplier: Some(form.supplier).filter(|s| *s != 0),
            minimum: parse_quantity(&zero(&form.minimum), "Minimum")?, price: money::amount(&zero(&form.price), "Price", money::currency_decimals(currency)?)?, ..Item::default()
        })
    }
}

/// `id` is 0 for a new item.
fn item_form(app: &App, user: &User, id: u64, typed: &ItemForm, error: &str) -> PageResult {
    user.need(Role::Editor)?;
    let suppliers: Vec<(u64, String)> = app.db.read(|r| r.list::<Supplier>(SUPPLIERS))?.into_iter().map(|s| (s.id, s.name)).collect();
    let title = if id == 0 { "Add an item" } else { "Edit item" };
    let back = if id == 0 { "/stock".to_owned() } else { format!("/stock/{id}") };
    let delete = html! { @if id != 0 { a class="btn danger" href={ (back) "/delete" } { "Delete" } } };
    let price = format!("Price for one, in {}", app.config.stock.currency);
    Ok(page(title).show(app, user, html! {
        (heading(title, "", delete))
        form method="post" class="card narrow" {
            (field("Name", "name", &typed.name))
            div class="pair" { (field("Part number", "code", &typed.code).hint("Empty makes one").optional()) (field("Group", "group", &typed.group).hint("Like \"Screws\"").optional()) }
            div class="pair" { (field("Unit", "unit", &typed.unit).hint("pcs, m, kg").optional()) (field("Minimum", "minimum", &typed.minimum).hint("Warns when there are fewer").optional()) }
            (select_id("Supplier", "supplier", "None", &suppliers, typed.supplier))
            div class="pair" { (field("Supplier's number", "supplier_code", &typed.supplier_code).optional()) (field(&price, "price", &typed.price).optional()) }
            (textarea("Notes", "notes", &typed.notes, ""))
            (error_text(error))
            div class="row" { button class="btn primary" { "Save" } a class="btn" href=(back) { "Cancel" } }
        }
    }))
}

fn item_saved(app: &App, user: &User, id: u64, typed: &ItemForm) -> PageResult<Response> {
    Ok(match typed.read(&app.config.stock.currency).and_then(|i| save_item(app, user, id, i)) {
        Ok(item) => Redirect::to(&format!("/stock/{}", item.id)).into_response(),
        Err(e) if e.status == StatusCode::UNPROCESSABLE_ENTITY => (e.status, item_form(app, user, id, typed, &e.message)?).into_response(),
        Err(e) => return Err(e.into()),
    })
}

async fn new_page(State(app): State<App>, Visitor(user): Visitor) -> PageResult {
    item_form(&app, &user, 0, &ItemForm { unit: "pcs".into(), ..ItemForm::default() }, "")
}

async fn new_send(State(app): State<App>, Visitor(user): Visitor, Form(form): Form<ItemForm>) -> PageResult<Response> {
    item_saved(&app, &user, 0, &form)
}

fn load_item(app: &App, id: u64) -> Result<Item> {
    app.db.read(|r| require(r.get(ITEMS, id)?, "Item"))
}

async fn edit_page(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult {
    item_form(&app, &user, id, &ItemForm::of(&load_item(&app, id)?, &app.config.stock.currency), "")
}

async fn edit_send(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>, Form(form): Form<ItemForm>) -> PageResult<Response> {
    item_saved(&app, &user, id, &form)
}

async fn delete_page(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult {
    user.need(Role::Editor)?;
    let title = format!("Delete {}?", load_item(&app, id)?.name);
    Ok(page("Delete item").show(&app, &user, confirm(&title, "Its stock and its whole history are deleted too. This can't be undone.", "Delete", &format!("/stock/{id}/edit"))))
}

async fn delete_send(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult<Redirect> {
    remove_item(&app, &user, id)?;
    Ok(Redirect::to("/stock"))
}

#[derive(Deserialize)]
struct Labels {
    /// Only this item. Without it, all of them.
    item: Option<u64>,
}

/// Labels to print and stick on the shelves. Scanning one opens the item.
async fn labels_page(State(app): State<App>, Visitor(user): Visitor, Query(chosen): Query<Labels>) -> PageResult {
    let mut items: Vec<Item> = app.db.read(|r| r.list(ITEMS))?;
    items.retain(|i| chosen.item.is_none_or(|id| id == i.id));
    items.sort_by_key(|i| (i.group.to_lowercase(), i.name.to_lowercase()));
    let back = chosen.item.map_or_else(|| "/stock".to_owned(), |id| format!("/stock/{id}"));
    Ok(page("Labels").show(&app, &user, html! {
        div class="screen-only" { (heading("Labels", "Print this page with Ctrl+P and stick them on the shelves. Scan one with a phone to open the item", html! { a class="btn" href=(back) { "Back" } }))
            @if app.config.server.site.is_empty() { p class="error" { "The labels lead to the address you opened this page with. Phones may not reach it. Set site under [server] in client.toml before you print." } } }
        div class="labels" { @for i in &items { div { img src={ "/stock/" (i.id) "/qr.svg" } alt=""; div { b { (i.name) } (i.code) } } } }
    }))
}

async fn qr_svg(State(app): State<App>, headers: HeaderMap, _: Visitor, Path(id): Path<u64>) -> PageResult<Response> {
    let address = format!("{}/stock/{}", site(&app, &headers), load_item(&app, id)?.id);
    Ok(([(header::CONTENT_TYPE, "image/svg+xml")], qr::svg(&address)?).into_response())
}

fn import_form(app: &App, user: &User, rows: &str, error: &str) -> PageResult {
    user.need(Role::Editor)?;
    Ok(page("Paste a list").show(app, user, html! {
        (heading("Paste a list", "From a spreadsheet, without the title row", html! { a class="btn" href="/stock" { "Back to the stock" } }))
        form method="post" class="card" {
            p { "The columns are: " b { "name, part number, how many, unit, minimum, place" } ". Only the name is needed." }
            p class="muted small" { "Items whose part number you already have aren't added again. Their count at that place is set to the new number. New places are added." } br;
            textarea name="rows" rows="12" required aria-label="Rows" placeholder="Hex bolt M8 × 40;B-840;250;pcs;50;Shelf A" { (rows) } br;
            (error_text(error))
            button class="btn primary" { "Add these" }
        }
    }))
}

async fn import_page(State(app): State<App>, Visitor(user): Visitor) -> PageResult {
    import_form(&app, &user, "", "")
}

#[derive(Deserialize)]
struct ImportForm {
    rows: String,
}

async fn import_send(State(app): State<App>, Visitor(user): Visitor, Form(form): Form<ImportForm>) -> PageResult<Response> {
    Ok(match import(&app, &user, &form.rows) {
        Ok(_) => Redirect::to("/stock").into_response(),
        Err(e) if e.status == StatusCode::UNPROCESSABLE_ENTITY => (e.status, import_form(&app, &user, &form.rows, &e.message)?).into_response(),
        Err(e) => return Err(e.into()),
    })
}

async fn export(State(app): State<App>, _: Visitor) -> PageResult<Response> {
    let (items, levels, places) = app.db.read(|r| Ok((r.list::<Item>(ITEMS)?, Levels::read(r)?, r.list::<Place>(PLACES)?)))?;
    let decimals = money::decimals(&app.config.stock.currency).unwrap_or(2);
    let place = |id: u64| places.iter().find(|p| p.id == id).map_or("", |p| p.name.as_str());
    let number = |q: Quantity| Plain(money::short(q, QUANTITY_DECIMALS));
    // The same first columns as a pasted list, one row for each place.
    let rows = items.iter().flat_map(|i| {
        let there = levels.places(i.id);
        let there = if there.is_empty() { vec![(0, 0)] } else { there.to_vec() };
        there.into_iter().map(|(at, count)| vec![Text(&i.name), Text(&i.code), number(count), Text(&i.unit), number(i.minimum), Text(place(at)), Text(&i.group), Plain(money::plain(i.price, decimals))]).collect::<Vec<_>>()
    });
    Ok(csv_file("stock.csv", "Name,Part number,Count,Unit,Minimum,Place,Group,Price", rows))
}

fn places_list(app: &App, user: &User, error: &str) -> PageResult {
    let (places, levels) = app.db.read(|r| Ok((r.list::<Place>(PLACES)?, Levels::read(r)?)))?;
    let edits = user.role >= Role::Editor;
    let count = |id: u64| levels.0.values().flatten().filter(|l| l.0 == id).count();
    Ok(page("Places").show(app, user, html! {
        (heading("Places", "Rooms, shelves, vans: wherever things are kept", html! { a class="btn" href="/stock" { "Back to the stock" } }))
        (error_text(error))
        @for p in &places { div class="card narrow" { @if edits { form method="post" action={ "/stock/places/" (p.id) } class="row" {
            input name="name" class="grow" value=(p.name) maxlength="60" required aria-label="Name";
            button class="btn" { "Rename" } @if count(p.id) == 0 { button class="btn danger" name="delete" value="yes" { "Delete" } }
        } } @else { b { (p.name) } } p class="muted small" { "Different items here: " (count(p.id)) } } }
        @if edits { form method="post" class="card narrow" { (field("New place", "name", "")) button class="btn primary" { "Add" } } }
    }))
}

async fn places_page(State(app): State<App>, Visitor(user): Visitor) -> PageResult {
    places_list(&app, &user, "")
}

#[derive(Deserialize)]
struct PlaceForm {
    name: String,
    #[serde(default)]
    delete: String,
}

fn place_saved(app: &App, user: &User, id: u64, form: &PlaceForm) -> PageResult<Response> {
    let done = if form.delete.is_empty() { save_place(app, user, id, &form.name).map(|_| ()) } else { remove_place(app, user, id) };
    Ok(match done {
        Ok(()) => Redirect::to("/stock/places").into_response(),
        Err(e) if e.status == StatusCode::UNPROCESSABLE_ENTITY => (e.status, places_list(app, user, &e.message)?).into_response(),
        Err(e) => return Err(e.into()),
    })
}

async fn place_add(State(app): State<App>, Visitor(user): Visitor, Form(form): Form<PlaceForm>) -> PageResult<Response> {
    place_saved(&app, &user, 0, &form)
}

async fn place_send(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>, Form(form): Form<PlaceForm>) -> PageResult<Response> {
    place_saved(&app, &user, id, &form)
}

async fn suppliers_page(State(app): State<App>, Visitor(user): Visitor) -> PageResult {
    let (suppliers, items, levels, orders) = app.db.read(|r| Ok((r.list::<Supplier>(SUPPLIERS)?, r.list::<Item>(ITEMS)?, Levels::read(r)?, orders::all(r)?)))?;
    let edits = user.role >= Role::Editor;
    let coming = on_order(&orders);
    let to_order = |id: u64| items.iter().filter(|i| i.supplier == Some(id) && suggestion(i, levels.total(i.id), coming.get(&i.id).copied().unwrap_or(0)) > 0).count();
    let actions = html! { div class="row" { a class="btn" href="/stock" { "Back to the stock" } @if edits { a class="btn primary" href="/stock/suppliers/new" { "New supplier" } } } };
    Ok(page("Suppliers").show(&app, &user, html! {
        (heading("Suppliers", "Where you buy", actions))
        @if suppliers.is_empty() { div class="card empty" { h2 { "No suppliers yet" } p class="muted" { "With a supplier for each item, an order fills itself with whatever runs low." } } }
        @for s in &suppliers { div class="card" {
            div class="row between" { h2 { (s.name) } @if edits { div class="row" {
                form method="post" action="/orders" { input type="hidden" name="supplier" value=(s.id); button class="btn" { "New order" @if to_order(s.id) > 0 { " (" (to_order(s.id)) " running low)" } } }
                a class="btn" href={ "/stock/suppliers/" (s.id) } { "Edit" }
            } } }
            p { (s.email) @if !s.email.is_empty() && !s.phone.is_empty() { ", " } (s.phone) }
            @if !s.notes.is_empty() { p class="muted small pre" { (s.notes) } }
        } }
    }))
}

/// `s.id` is 0 for a new one.
fn supplier_form(app: &App, user: &User, s: &Supplier, error: &str) -> PageResult {
    user.need(Role::Editor)?;
    let title = if s.id == 0 { "New supplier" } else { "Edit supplier" };
    Ok(page(title).show(app, user, html! {
        (heading(title, "", html! {}))
        form method="post" class="card narrow" {
            (field("Name", "name", &s.name))
            div class="pair" { (field("Email", "email", &s.email).email().optional()) (field("Phone", "phone", &s.phone).optional()) }
            (textarea("Notes", "notes", &s.notes, "Like your customer number or the delivery time"))
            (error_text(error))
            div class="row" { button class="btn primary" { "Save" } a class="btn" href="/stock/suppliers" { "Cancel" } }
        }
        @if s.id != 0 { form method="post" action={ "/stock/suppliers/" (s.id) "/delete" } { button class="btn danger" { "Delete this supplier" } } }
    }))
}

fn supplier_saved(app: &App, user: &User, typed: &Supplier) -> PageResult<Response> {
    Ok(match save_supplier(app, user, typed.id, typed) {
        Ok(_) => Redirect::to("/stock/suppliers").into_response(),
        Err(e) if e.status == StatusCode::UNPROCESSABLE_ENTITY => (e.status, supplier_form(app, user, typed, &e.message)?).into_response(),
        Err(e) => return Err(e.into()),
    })
}

async fn new_supplier(State(app): State<App>, Visitor(user): Visitor) -> PageResult {
    supplier_form(&app, &user, &Supplier::default(), "")
}

async fn new_supplier_send(State(app): State<App>, Visitor(user): Visitor, Form(form): Form<Supplier>) -> PageResult<Response> {
    supplier_saved(&app, &user, &Supplier { id: 0, ..form })
}

async fn edit_supplier(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult {
    supplier_form(&app, &user, &app.db.read(|r| require(r.get(SUPPLIERS, id)?, "Supplier"))?, "")
}

async fn edit_supplier_send(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>, Form(form): Form<Supplier>) -> PageResult<Response> {
    supplier_saved(&app, &user, &Supplier { id, ..form })
}

async fn delete_supplier(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult<Redirect> {
    remove_supplier(&app, &user, id)?;
    Ok(Redirect::to("/stock/suppliers"))
}

pub fn routes() -> Router<App> {
    Router::new()
        .route("/stock", get(list_page))
        .route("/stock/new", get(new_page).post(new_send))
        .route("/stock/import", get(import_page).post(import_send))
        .route("/stock/export.csv", get(export))
        .route("/stock/labels", get(labels_page))
        .route("/stock/places", get(places_page).post(place_add))
        .route("/stock/places/{id}", post(place_send))
        .route("/stock/suppliers", get(suppliers_page))
        .route("/stock/suppliers/new", get(new_supplier).post(new_supplier_send))
        .route("/stock/suppliers/{id}", get(edit_supplier).post(edit_supplier_send))
        .route("/stock/suppliers/{id}/delete", post(delete_supplier))
        .route("/stock/{id}", get(show_page))
        .route("/stock/{id}/edit", get(edit_page).post(edit_send))
        .route("/stock/{id}/delete", get(delete_page).post(delete_send))
        .route("/stock/{id}/book", post(book_send))
        .route("/stock/{id}/parts", post(part_send))
        .route("/stock/{id}/build", post(build_send))
        .route("/stock/{id}/qr.svg", get(qr_svg))
}
