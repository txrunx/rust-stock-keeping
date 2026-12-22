//! Pages for purchase orders.

use super::orders::{all, create, load, receive, set_line, set_note, set_status, Order, Status};
use super::pages::place_select;
use super::*;
use crate::input::select_id;
use crate::ui::{badge, error_text, field, heading, textarea, Page, PageResult, Visitor};
use axum::response::{IntoResponse, Redirect, Response};
use axum::Form;
use maud::{html, Markup};

fn page(title: &str) -> Page<'_> {
    Page { title, current: "/orders", refresh_secs: None }
}

fn status_badge(status: Status) -> Markup {
    match status {
        Status::Draft => badge("", "■", "Draft"),
        Status::Sent => badge("retry", "…", "On the way"),
        Status::Done => badge("up", "✓", "Arrived"),
        Status::Cancelled => badge("down", "✕", "Cancelled"),
    }
}

async fn list_page(State(app): State<App>, Visitor(user): Visitor) -> PageResult {
    let mut orders = app.db.read(all)?;
    orders.sort_by_key(|o| (!o.is_open(), std::cmp::Reverse(o.id)));
    let actions = html! { @if user.role >= Role::Editor { a class="btn primary" href="/stock/suppliers" { "New order" } } };
    Ok(page("Orders").show(&app, &user, html! {
        (heading("Orders", "What you ordered, and what has arrived", actions))
        @if orders.is_empty() { div class="card empty" { h2 { "No orders yet" } p class="muted" { "Choose a supplier to start one. It fills itself with whatever runs low." } } }
        @else { div class="card scroll" { table {
            thead { tr { th { "Order" } th { "Date" } th class="num" { "Items" } th class="num" { "Cost" } th { "Status" } } }
            tbody { @for o in &orders { tr {
                td { a href={ "/orders/" (o.id) } { (o.id) ", " (o.supplier_name) } }
                td { (o.sent.unwrap_or(o.created)) }
                td class="num" { (o.lines.len()) }
                td class="num" { (money::show(o.cost(), &app.config.stock.currency)) }
                td { (status_badge(o.status)) }
            } } }
        } } }
    }))
}

/// The order as a text to paste into an email.
fn as_text(app: &App, order: &Order) -> String {
    let lines: Vec<String> = order.lines.iter().map(|l| {
        let code = if l.code.is_empty() { String::new() } else { format!(" (your number {})", l.code) };
        format!("- {} {}{code}", amount_text(l.quantity, &l.unit), l.name)
    }).collect();
    let note = if order.note.is_empty() { String::new() } else { format!("\n\n{}", order.note) };
    format!("Hello,\n\nwe would like to order:\n\n{}{note}\n\nOur order number is {}.\n\n{}", lines.join("\n"), order.id, app.config.client.name)
}

fn order_page(app: &App, user: &User, id: u64, error: &str) -> PageResult {
    let (order, items, places, supplier) = app.db.read(|r| {
        let order = load(r, id)?;
        let supplier: Option<Supplier> = r.get(SUPPLIERS, order.supplier)?;
        Ok((order, r.list::<Item>(ITEMS)?, r.list::<Place>(PLACES)?, supplier))
    })?;
    let here = format!("/orders/{id}");
    let edits = user.role >= Role::Editor;
    let (is_draft, is_sent) = (order.status == Status::Draft, order.status == Status::Sent);
    let currency = &app.config.stock.currency;
    let mut others: Vec<&Item> = items.iter().filter(|i| order.lines.iter().all(|l| l.item != i.id)).collect();
    others.sort_by_key(|i| (i.supplier != Some(order.supplier), i.name.to_lowercase()));
    let others: Vec<(u64, String)> = others.iter().map(|i| (i.id, format!("{} ({})", i.name, i.code))).collect();
    let title = format!("Order {id}");
    let nothing_came = order.lines.iter().all(|l| l.received == 0);
    Ok(page(&title).show(app, user, html! {
        (heading(&title, &order.supplier_name, status_badge(order.status)))
        (error_text(error))
        div class="card" {
            @if order.lines.is_empty() { p class="muted" { "Nothing on it yet. Nothing from this supplier runs low." } }
            @else { form method="post" action={ (here) @if is_draft { "/lines" } @else { "/receive" } } {
                div class="scroll" { table {
                    thead { tr { th { "Item" } @if is_sent && edits { th { "Arrived now" } } th class="num" { @if is_draft { "Ordered" } @else { "Arrived" } } th class="num" { "Cost" } } }
                    tbody { @for l in &order.lines { tr {
                        td { a href={ "/stock/" (l.item) } { (l.name) } @if !l.code.is_empty() { div class="muted small" { (l.code) } } }
                        @if is_sent && edits { td { input class="amount" name=(l.item) value=(money::short(l.missing(), QUANTITY_DECIMALS)) inputmode="decimal" aria-label={ "How many arrived of " (l.name) }; } }
                        td class="num" { @if is_draft && edits { input class="amount" name=(l.item) value=(money::short(l.quantity, QUANTITY_DECIMALS)) inputmode="decimal" aria-label={ "How many " (l.name) }; " " (l.unit) }
                            @else if is_draft { (amount_text(l.quantity, &l.unit)) } @else { (money::short(l.received, QUANTITY_DECIMALS)) " of " (amount_text(l.quantity, &l.unit)) } }
                        td class="num" { (money::show(l.cost(), currency)) }
                    } } }
                } }
                div class="row between" { b { "Together " (money::show(order.cost(), currency)) } }
                @if edits && is_draft { button class="btn" { "Save the numbers" } p class="muted small" { br; "0 takes a line off." } }
                @if edits && is_sent { (place_select("Where do you put them", "place", &places, places.first().map_or(0, |p| p.id))) button class="btn primary" { "Add to the stock" } }
            } }
        }
        @if edits && is_draft { div class="halves" {
            form method="post" action={ (here) "/lines" } class="card" { h2 { "Add an item" }
                (select_id("Item", "new", "Choose…", &others, 0)) (field("How many", "quantity", "")) button class="btn" { "Add" } }
            form method="post" action={ (here) "/note" } class="card" { h2 { "For the supplier" }
                (textarea("Note", "note", &order.note, "Like your customer number or the address")) button class="btn" { "Save" } }
        } }
        @if order.is_open() && !order.lines.is_empty() { div class="card" { h2 { "Text for the supplier" }
            p class="muted small" { "Copy this into an email" @if let Some(s) = supplier.filter(|s| !s.email.is_empty()) { " to " b { (s.email) } } ". This program doesn't send it." } br;
            p class="pre copy plain" { (as_text(app, &order)) }
        } }
        @if edits && order.is_open() { form method="post" action={ (here) "/status" } class="row" {
            @if is_draft { button class="btn primary" name="status" value="sent" { "I sent it" } }
            @if is_sent { button class="btn" name="status" value="done" { "The rest isn't coming" } }
            @if nothing_came { button class="btn danger" name="status" value="cancelled" { "Cancel the order" } }
        } }
    }))
}

async fn show_page(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>) -> PageResult {
    order_page(&app, &user, id, "")
}

#[derive(Deserialize)]
struct NewOrder {
    supplier: u64,
}

async fn new_send(State(app): State<App>, Visitor(user): Visitor, Form(form): Form<NewOrder>) -> PageResult<Redirect> {
    let order = create(&app, &user, form.supplier)?;
    Ok(Redirect::to(&format!("/orders/{}", order.id)))
}

/// Shows the order again, with the mistake if there was one.
fn answer(app: &App, user: &User, id: u64, done: Result<()>) -> PageResult<Response> {
    Ok(match done {
        Ok(()) => Redirect::to(&format!("/orders/{id}")).into_response(),
        Err(e) if e.status == StatusCode::UNPROCESSABLE_ENTITY => (e.status, order_page(app, user, id, &e.message)?).into_response(),
        Err(e) => return Err(e.into()),
    })
}

type Fields = HashMap<String, String>;

/// The number fields, which are named after their item.
fn numbers(fields: &Fields) -> Result<Vec<(u64, Quantity)>> {
    fields.iter().filter_map(|(name, value)| Some((name.parse::<u64>().ok()?, value)))
        .map(|(item, value)| Ok((item, if value.trim().is_empty() { 0 } else { parse_quantity(value, "How many")? }))).collect()
}

async fn lines_send(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>, Form(fields): Form<Fields>) -> PageResult<Response> {
    let get = |key: &str| fields.get(key).map_or("", String::as_str);
    let lines = match get("new") {
        "" => numbers(&fields),
        "0" => Err(AppError::invalid("Choose an item")),
        new => parse_quantity(get("quantity"), "How many").map(|q| vec![(new.parse().unwrap_or(0), q)]),
    };
    let done = lines.and_then(|lines| lines.iter().try_for_each(|(item, quantity)| set_line(&app, &user, id, *item, *quantity)));
    answer(&app, &user, id, done)
}

async fn receive_send(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>, Form(fields): Form<Fields>) -> PageResult<Response> {
    let place = fields.get("place").and_then(|p| p.parse().ok()).unwrap_or(0);
    let done = numbers(&fields).and_then(|arrived| receive(&app, &user, id, place, &arrived));
    answer(&app, &user, id, done)
}

#[derive(Deserialize)]
struct NoteForm {
    note: String,
}

async fn note_send(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>, Form(form): Form<NoteForm>) -> PageResult<Response> {
    answer(&app, &user, id, set_note(&app, &user, id, &form.note))
}

#[derive(Deserialize)]
struct StatusForm {
    status: Status,
}

async fn status_send(State(app): State<App>, Visitor(user): Visitor, Path(id): Path<u64>, Form(form): Form<StatusForm>) -> PageResult<Response> {
    answer(&app, &user, id, set_status(&app, &user, id, form.status))
}

pub fn routes() -> Router<App> {
    Router::new()
        .route("/orders", get(list_page).post(new_send))
        .route("/orders/{id}", get(show_page))
        .route("/orders/{id}/lines", post(lines_send))
        .route("/orders/{id}/receive", post(receive_send))
        .route("/orders/{id}/note", post(note_send))
        .route("/orders/{id}/status", post(status_send))
}
