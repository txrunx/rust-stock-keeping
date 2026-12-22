//! Purchase orders: what was ordered, and what has arrived.

use super::*;
use crate::date::Date;

const ORDERS: &str = "stock_orders";

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    /// Not sent to the supplier yet.
    Draft,
    Sent,
    Done,
    Cancelled,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Line {
    pub item: u64,
    /// The name, unit, number and price when it was ordered.
    pub name: String,
    pub unit: String,
    pub code: String,
    pub price: i64,
    pub quantity: Quantity,
    pub received: Quantity,
}

impl Line {
    pub fn missing(&self) -> Quantity {
        (self.quantity - self.received).max(0)
    }

    pub fn cost(&self) -> i64 {
        let cost = money::divide(i128::from(self.price) * i128::from(self.quantity), 10_i128.pow(QUANTITY_DECIMALS));
        i64::try_from(cost).unwrap_or(i64::MAX)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Order {
    pub id: u64,
    pub supplier: u64,
    /// The name, because the supplier may be gone later.
    pub supplier_name: String,
    pub status: Status,
    pub lines: Vec<Line>,
    pub note: String,
    pub created: Date,
    pub sent: Option<Date>,
}

impl Order {
    pub fn is_open(&self) -> bool {
        matches!(self.status, Status::Draft | Status::Sent)
    }

    pub fn cost(&self) -> i64 {
        self.lines.iter().map(Line::cost).fold(0, i64::saturating_add)
    }
}

pub fn all(r: &Reader) -> Result<Vec<Order>> {
    r.list(ORDERS)
}

pub fn load(r: &Reader, id: u64) -> Result<Order> {
    require(r.get(ORDERS, id)?, "Order")
}

pub fn has_open(w: &Writer, matches: impl Fn(&Order) -> bool) -> Result<bool> {
    Ok(w.list::<Order>(ORDERS)?.iter().any(|o| o.is_open() && matches(o)))
}

/// How many of each item are on the way or on a draft.
pub fn on_order(orders: &[Order]) -> HashMap<u64, Quantity> {
    let mut all = HashMap::new();
    for line in orders.iter().filter(|o| o.is_open()).flat_map(|o| &o.lines) {
        *all.entry(line.item).or_default() += line.missing();
    }
    all
}

/// Enough to reach twice the minimum, counting what is on the way.
pub fn suggestion(item: &Item, total: Quantity, coming: Quantity) -> Quantity {
    if is_low(item, total + coming) { item.minimum * 2 - total - coming } else { 0 }
}

/// A new draft, with everything from this supplier that runs low.
pub fn create(app: &App, user: &User, supplier: u64) -> Result<Order> {
    user.need(Role::Editor)?;
    let created = Date::today(&app.config);
    app.db.write(|w| {
        let from: Supplier = require(w.get(SUPPLIERS, supplier)?, "Supplier")?;
        let levels = Levels::collect(&w.0.open_table(LEVELS)?)?;
        let coming = on_order(&w.list::<Order>(ORDERS)?);
        let lines = w.list::<Item>(ITEMS)?.iter().filter(|i| i.supplier == Some(supplier)).filter_map(|item| {
            let quantity = suggestion(item, levels.total(item.id), coming.get(&item.id).copied().unwrap_or(0));
            (quantity > 0).then(|| line(item, quantity))
        }).collect();
        let order = Order { id: w.next_id(ORDERS)?, supplier, supplier_name: from.name, status: Status::Draft, lines, note: String::new(), created, sent: None };
        w.put(ORDERS, order.id, &order)?;
        Ok(order)
    })
}

fn line(item: &Item, quantity: Quantity) -> Line {
    Line { item: item.id, name: item.name.clone(), unit: item.unit.clone(), code: item.supplier_code.clone(), price: item.price, quantity, received: 0 }
}

fn change<T>(app: &App, user: &User, id: u64, change: impl FnOnce(&Writer, &mut Order) -> Result<T>) -> Result<T> {
    user.need(Role::Editor)?;
    app.db.write(|w| {
        let mut order: Order = require(w.get(ORDERS, id)?, "Order")?;
        let value = change(w, &mut order)?;
        w.put(ORDERS, id, &order)?;
        Ok(value)
    })
}

fn need(order: &Order, status: Status) -> Result<()> {
    if order.status == status { Ok(()) } else { Err(AppError::conflict("This order can't be changed that way any more")) }
}

/// Sets how many of an item are ordered. 0 takes it off the order.
pub fn set_line(app: &App, user: &User, id: u64, item: u64, quantity: Quantity) -> Result<()> {
    if !(0..LARGEST).contains(&quantity) {
        return Err(AppError::invalid("Enter how many"));
    }
    change(app, user, id, |w, order| {
        need(order, Status::Draft)?;
        let old = order.lines.iter().position(|l| l.item == item);
        match (old, quantity) {
            (Some(at), 0) => { order.lines.remove(at); }
            (Some(at), _) => order.lines[at].quantity = quantity,
            (None, 0) => {}
            (None, _) => order.lines.push(line(&require(w.get::<Item>(ITEMS, item)?, "Item")?, quantity)),
        }
        Ok(())
    })
}

pub fn set_note(app: &App, user: &User, id: u64, note: &str) -> Result<()> {
    let note = text(note, "Note", 1000)?;
    change(app, user, id, |_, order| { order.note = note; Ok(()) })
}

pub fn set_status(app: &App, user: &User, id: u64, status: Status) -> Result<()> {
    let today = Date::today(&app.config);
    change(app, user, id, |_, order| {
        match status {
            Status::Sent => {
                need(order, Status::Draft)?;
                if order.lines.is_empty() {
                    return Err(AppError::invalid("Add something to order first"));
                }
                order.sent = Some(today);
            }
            // Also for an order that will never be complete.
            Status::Done => need(order, Status::Sent)?,
            Status::Cancelled if order.is_open() && order.lines.iter().all(|l| l.received == 0) => {}
            _ => return Err(AppError::conflict("This order can't be changed that way any more")),
        }
        order.status = status;
        Ok(())
    })
}

/// Books what arrived into a place. The order is done when nothing is missing.
pub fn receive(app: &App, user: &User, id: u64, place: u64, arrived: &[(u64, Quantity)]) -> Result<()> {
    if arrived.iter().any(|(_, q)| !(0..LARGEST).contains(q)) || arrived.iter().all(|(_, q)| *q == 0) {
        return Err(AppError::invalid("Enter how many arrived"));
    }
    change(app, user, id, |w, order| {
        need(order, Status::Sent)?;
        let place = place_for(w, place)?;
        for (item, quantity) in arrived.iter().filter(|(_, q)| *q > 0) {
            let line = require(order.lines.iter_mut().find(|l| l.item == *item), "Line")?;
            let item: Item = require(w.get(ITEMS, *item)?, "Item")?;
            line.received += quantity;
            apply(w, &item, &place, Change { kind: Kind::Received, quantity: *quantity, note: &format!("Order {id}, {}", order.supplier_name), by: &user.name })?;
        }
        if order.lines.iter().all(|l| l.missing() == 0) {
            order.status = Status::Done;
        }
        Ok(())
    })
}

#[derive(Deserialize)]
struct NewOrder {
    supplier: u64,
}

#[derive(Deserialize)]
struct NewLine {
    item: u64,
    quantity: Quantity,
}

#[derive(Deserialize)]
struct NewStatus {
    status: Status,
}

#[derive(Deserialize)]
struct Arrived {
    #[serde(default)]
    place: u64,
    lines: Vec<NewLine>,
}

async fn api_list(State(app): State<App>, _: User) -> Result<Json<Vec<Order>>> {
    app.db.read(all).map(Json)
}

async fn api_show(State(app): State<App>, _: User, Path(id): Path<u64>) -> Result<Json<Order>> {
    app.db.read(|r| load(r, id)).map(Json)
}

async fn api_add(State(app): State<App>, user: User, Json(new): Json<NewOrder>) -> Result<Json<Order>> {
    create(&app, &user, new.supplier).map(Json)
}

async fn api_line(State(app): State<App>, user: User, Path(id): Path<u64>, Json(new): Json<NewLine>) -> Result<Json<Order>> {
    set_line(&app, &user, id, new.item, new.quantity)?;
    app.db.read(|r| load(r, id)).map(Json)
}

async fn api_status(State(app): State<App>, user: User, Path(id): Path<u64>, Json(new): Json<NewStatus>) -> Result<Json<Order>> {
    set_status(&app, &user, id, new.status)?;
    app.db.read(|r| load(r, id)).map(Json)
}

async fn api_receive(State(app): State<App>, user: User, Path(id): Path<u64>, Json(new): Json<Arrived>) -> Result<Json<Order>> {
    let lines: Vec<(u64, Quantity)> = new.lines.iter().map(|l| (l.item, l.quantity)).collect();
    receive(&app, &user, id, new.place, &lines)?;
    app.db.read(|r| load(r, id)).map(Json)
}

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/orders", get(api_list).post(api_add))
        .route("/api/orders/{id}", get(api_show))
        .route("/api/orders/{id}/lines", put(api_line))
        .route("/api/orders/{id}/status", put(api_status))
        .route("/api/orders/{id}/receive", post(api_receive))
}
