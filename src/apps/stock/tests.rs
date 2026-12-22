use crate::tests::{server_with, Server};
use reqwest::Method;
use serde_json::{json, Value};

struct Setup { s: Server, admin: String }

impl Setup {
    async fn new() -> Self {
        let s = server_with("").await;
        let admin = s.setup().await;
        Self { s, admin }
    }

    async fn call(&self, method: Method, path: &str, body: Value) -> (u16, Value) {
        let (status, answer, _) = self.s.call(&self.admin, method, path, body).await;
        (status, answer)
    }

    async fn post(&self, path: &str, body: Value) -> (u16, Value) {
        self.call(Method::POST, path, body).await
    }

    /// With this many in the storeroom.
    async fn item(&self, name: &str, count: i64, more: Value) -> u64 {
        let mut item = json!({ "name": name });
        item.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        let id = self.post("/api/stock", item).await.1["id"].as_u64().unwrap();
        if count > 0 {
            assert_eq!(self.book(id, "add", count).await.0, 200);
        }
        id
    }

    async fn book(&self, id: u64, action: &str, count: i64) -> (u16, Value) {
        self.post(&format!("/api/stock/{id}/book"), json!({ "action": action, "quantity": count * 1000 })).await
    }

    async fn total(&self, id: u64) -> i64 {
        self.call(Method::GET, &format!("/api/stock/{id}"), Value::Null).await.1["total"].as_i64().unwrap() / 1000
    }

    /// Bolts run low: 2 left, the minimum is 10.
    async fn order(&self) -> Value {
        let supplier = self.post("/api/stock/suppliers", json!({ "name": "Bolt Shop" })).await.1["id"].clone();
        self.item("Bolt", 2, json!({ "minimum": 10_000, "supplier": supplier, "price": 25 })).await;
        self.post("/api/orders", json!({ "supplier": supplier })).await.1
    }

    async fn status(&self, status: &str) -> u16 {
        self.call(Method::PUT, "/api/orders/1/status", json!({ "status": status })).await.0
    }

    async fn receive(&self, count: i64) -> (u16, Value) {
        self.post("/api/orders/1/receive", json!({ "lines": [{ "item": 1, "quantity": count * 1000 }] })).await
    }

    async fn form(&self, path: &str, form: &str) -> (u16, String) {
        let request = self.s.request(&self.admin, Method::POST, path).header("content-type", "application/x-www-form-urlencoded");
        let answer = request.body(form.to_owned()).send().await.unwrap();
        (answer.status().as_u16(), answer.text().await.unwrap())
    }
}

#[tokio::test]
async fn adding_and_taking_change_the_stock() {
    let t = Setup::new().await;
    let bolt = t.item("Bolt", 10, json!({})).await;
    assert_eq!(t.book(bolt, "take", 3).await.1["total"], 7000);
}

#[tokio::test]
async fn nobody_can_take_more_than_there_is() {
    let t = Setup::new().await;
    let bolt = t.item("Bolt", 10, json!({})).await;
    assert_eq!(t.book(bolt, "take", 11).await.0, 422);
    assert_eq!(t.total(bolt).await, 10);
}

#[tokio::test]
async fn a_count_replaces_the_number() {
    let t = Setup::new().await;
    let bolt = t.item("Bolt", 10, json!({})).await;
    assert_eq!(t.book(bolt, "count", 4).await.1["total"], 4000);
}

#[tokio::test]
async fn moving_keeps_the_total() {
    let t = Setup::new().await;
    let bolt = t.item("Bolt", 10, json!({})).await;
    t.post("/api/stock/places", json!({ "name": "Van" })).await;
    let moved = t.post("/api/stock/1/book", json!({ "action": "move", "quantity": 4000, "place": 1, "to": 2 })).await;
    assert_eq!(moved.1["total"], 10_000);
    let places = t.call(Method::GET, &format!("/api/stock/{bolt}"), Value::Null).await.1["places"].clone();
    assert_eq!(places, json!([{ "place": 1, "quantity": 6000 }, { "place": 2, "quantity": 4000 }]));
}

#[tokio::test]
async fn with_two_places_one_must_be_chosen() {
    let t = Setup::new().await;
    let bolt = t.item("Bolt", 10, json!({})).await;
    t.post("/api/stock/places", json!({ "name": "Van" })).await;
    assert_eq!(t.book(bolt, "take", 1).await.0, 422);
}

#[tokio::test]
async fn a_place_with_things_in_it_stays() {
    let t = Setup::new().await;
    t.item("Bolt", 10, json!({})).await;
    assert_eq!(t.call(Method::DELETE, "/api/stock/places/1", Value::Null).await.0, 409);
}

#[tokio::test]
async fn part_numbers_are_unique() {
    let t = Setup::new().await;
    t.item("Bolt", 0, json!({ "code": "B-1" })).await;
    assert_eq!(t.post("/api/stock", json!({ "name": "Nut", "code": "b-1" })).await.0, 422);
}

#[tokio::test]
async fn items_without_a_number_get_one() {
    let t = Setup::new().await;
    t.item("Bolt", 0, json!({ "code": "P-0002" })).await;
    assert_eq!(t.post("/api/stock", json!({ "name": "Nut" })).await.1["code"], "P-0003");
}

#[tokio::test]
async fn low_items_are_marked() {
    let t = Setup::new().await;
    t.item("Bolt", 9, json!({ "minimum": 10_000 })).await;
    t.item("Nut", 10, json!({ "minimum": 10_000 })).await;
    let page = t.s.page(&t.admin, "/stock?show=low").await.1;
    assert!(page.contains(">Bolt<") && !page.contains(">Nut<"));
}

#[tokio::test]
async fn building_uses_the_parts() {
    let t = Setup::new().await;
    let (wheel, bike) = (t.item("Wheel", 5, json!({})).await, t.item("Bike", 0, json!({})).await);
    t.call(Method::PUT, &format!("/api/stock/{bike}/parts"), json!({ "item": wheel, "quantity": 2000 })).await;
    assert_eq!(t.post(&format!("/api/stock/{bike}/build"), json!({ "count": 2 })).await.0, 200);
    assert_eq!((t.total(wheel).await, t.total(bike).await), (1, 2));
}

#[tokio::test]
async fn building_without_enough_parts_changes_nothing() {
    let t = Setup::new().await;
    let (wheel, bell, bike) = (t.item("Wheel", 5, json!({})).await, t.item("Bell", 0, json!({})).await, t.item("Bike", 0, json!({})).await);
    for (part, count) in [(wheel, 2), (bell, 1)] {
        t.call(Method::PUT, &format!("/api/stock/{bike}/parts"), json!({ "item": part, "quantity": count * 1000 })).await;
    }
    let (status, answer) = t.post(&format!("/api/stock/{bike}/build"), json!({ "count": 1 })).await;
    assert!(status == 422 && answer["error"].as_str().unwrap().contains("1 pcs Bell"), "{answer}");
    assert_eq!(t.total(wheel).await, 5);
}

#[tokio::test]
async fn parts_in_different_places_cannot_be_built_together() {
    let t = Setup::new().await;
    let (wheel, bell, bike) = (t.item("Wheel", 5, json!({})).await, t.item("Bell", 5, json!({})).await, t.item("Bike", 0, json!({})).await);
    for part in [wheel, bell] {
        t.call(Method::PUT, &format!("/api/stock/{bike}/parts"), json!({ "item": part, "quantity": 1000 })).await;
    }
    t.post("/api/stock/places", json!({ "name": "Van" })).await;
    t.post(&format!("/api/stock/{bell}/book"), json!({ "action": "move", "quantity": 5000, "place": 1, "to": 2 })).await;
    let page = t.s.page(&t.admin, &format!("/stock/{bike}")).await.1;
    assert!(page.contains("Can be built now</p><p class=\"stat\">0<"), "{page}");
}

#[tokio::test]
async fn a_part_that_is_used_cannot_be_deleted() {
    let t = Setup::new().await;
    let (wheel, bike) = (t.item("Wheel", 5, json!({})).await, t.item("Bike", 0, json!({})).await);
    t.call(Method::PUT, &format!("/api/stock/{bike}/parts"), json!({ "item": wheel, "quantity": 2000 })).await;
    assert_eq!(t.call(Method::DELETE, &format!("/api/stock/{wheel}"), Value::Null).await.0, 409);
}

#[tokio::test]
async fn editing_an_item_keeps_its_parts() {
    let t = Setup::new().await;
    let (wheel, bike) = (t.item("Wheel", 5, json!({})).await, t.item("Bike", 0, json!({})).await);
    t.call(Method::PUT, &format!("/api/stock/{bike}/parts"), json!({ "item": wheel, "quantity": 2000 })).await;
    let bike = t.call(Method::PUT, &format!("/api/stock/{bike}"), json!({ "name": "City bike" })).await.1;
    assert_eq!(bike["parts"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn an_order_fills_itself_with_what_runs_low() {
    let t = Setup::new().await;
    let order = t.order().await;
    assert_eq!(order["lines"][0]["quantity"], 18_000);
}

#[tokio::test]
async fn what_is_ordered_is_not_ordered_twice() {
    let t = Setup::new().await;
    t.order().await;
    let second = t.post("/api/orders", json!({ "supplier": 1 })).await.1;
    assert_eq!(second["lines"], json!([]));
}

#[tokio::test]
async fn an_order_is_done_when_everything_arrived() {
    let t = Setup::new().await;
    t.order().await;
    t.status("sent").await;
    assert_eq!(t.receive(10).await.1["status"], "sent");
    assert_eq!(t.receive(8).await.1["status"], "done");
    assert_eq!(t.total(1).await, 20);
}

#[tokio::test]
async fn a_draft_cannot_be_received() {
    let t = Setup::new().await;
    t.order().await;
    assert_eq!(t.receive(1).await.0, 409);
}

#[tokio::test]
async fn an_order_that_partly_arrived_cannot_be_cancelled() {
    let t = Setup::new().await;
    t.order().await;
    t.status("sent").await;
    t.receive(1).await;
    assert_eq!(t.status("cancelled").await, 409);
}

#[tokio::test]
async fn a_supplier_with_an_open_order_stays() {
    let t = Setup::new().await;
    t.order().await;
    assert_eq!(t.call(Method::DELETE, "/api/stock/suppliers/1", Value::Null).await.0, 409);
}

#[tokio::test]
async fn the_order_text_has_everything_for_the_supplier() {
    let t = Setup::new().await;
    t.order().await;
    assert!(t.s.page(&t.admin, "/orders/1").await.1.contains("- 18 pcs Bolt"));
}

#[tokio::test]
async fn a_pasted_list_is_added() {
    let t = Setup::new().await;
    let (status, _) = t.form("/stock/import", "rows=Bolt%3BB-1%3B250%3Bpcs%3B50%3BShelf+A%0D%0ACable%3B%3B12.5%3Bm").await;
    assert_eq!(status, 303);
    assert_eq!((t.total(1).await, t.total(2).await), (250, 12));
}

#[tokio::test]
async fn pasting_a_list_again_counts_again() {
    let t = Setup::new().await;
    for count in [250, 200] {
        t.form("/stock/import", &format!("rows=Bolt%3BB-1%3B{count}")).await;
    }
    assert_eq!(t.total(1).await, 200);
}

#[tokio::test]
async fn one_wrong_row_stops_the_whole_list() {
    let t = Setup::new().await;
    let (status, page) = t.form("/stock/import", "rows=Bolt%3BB-1%3B250%0ANut%3BN-1%3Bmany").await;
    assert!(status == 422 && page.contains("Row 2: How many"));
    assert_eq!(t.call(Method::GET, "/api/stock", Value::Null).await.1, json!([]));
}

#[tokio::test]
async fn viewers_can_look_but_not_change() {
    let t = Setup::new().await;
    t.item("Bolt", 10, json!({})).await;
    let viewer = t.s.add_user(&t.admin, "viewer").await;
    assert_eq!(t.s.page(&viewer, "/stock/1").await.0, 200);
    assert_eq!(t.s.call(&viewer, Method::POST, "/api/stock/1/book", json!({ "action": "take", "quantity": 1000 })).await.0, 403);
}

#[tokio::test]
async fn a_wrong_number_keeps_what_was_typed() {
    let t = Setup::new().await;
    t.item("Bolt", 10, json!({})).await;
    let (status, page) = t.form("/stock/1/book", "action=take&quantity=1%2C5&note=Job+7").await;
    assert!(status == 422 && page.contains("value=\"Job 7\""));
}

#[tokio::test]
async fn labels_lead_to_the_item() {
    let t = Setup::new().await;
    t.item("Bolt", 1, json!({})).await;
    assert!(t.s.page(&t.admin, "/stock/1/qr.svg").await.1.starts_with("<svg"));
}

#[tokio::test]
async fn every_page_opens() {
    let t = Setup::new().await;
    t.order().await;
    for path in ["/stock", "/stock?q=bolt", "/stock/new", "/stock/1", "/stock/1/edit", "/stock/1/delete", "/stock/import", "/stock/export.csv", "/stock/labels", "/stock/labels?item=1",
        "/stock/places", "/stock/suppliers", "/stock/suppliers/new", "/stock/suppliers/1", "/orders", "/orders/1"] {
        assert_eq!(t.s.page(&t.admin, path).await.0, 200, "{path}");
    }
    t.status("sent").await;
    assert_eq!(t.s.page(&t.admin, "/orders/1").await.0, 200);
}
