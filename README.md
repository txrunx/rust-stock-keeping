# Rust Stock Keeping

Know what you have, where it is and what to order next. One small Rust program with a web dashboard, sign-in, QR labels and alerts.

![Stock list with one item running low](/docs/stock.jpg)

## What it does

- Keeps a list of items with part number, group, unit, minimum, supplier, price and notes.
- Counts stock in several places, like a storeroom, a shelf and a van, and moves it between them.
- Records every change: who, when, how many and why. Nobody can take more than there is.
- Warns in Slack, Discord or any JSON webhook when an item drops below its minimum, and marks it in the list.
- Prints labels with QR codes. Scan one with a phone to open the item and take or add some.
- Knows what a product is built from. Building it takes all parts from the stock, or none if one is missing.
- Fills an order with everything from a supplier that runs low, counting what is already on the way.
- Books deliveries into a place, also when only a part arrives.
- Takes whole lists pasted from a spreadsheet, and downloads the stock as one.

It is inspired by InvenTree and written from scratch.

## Start with it

1. Under **Places**, add where things are kept. Without one, a "Storeroom" is made for you.
2. Under **Suppliers**, add where you buy.
3. Under **Paste a list**, paste the items you have in a spreadsheet, or add them one by one.
4. Set `site` in `client.toml` to the address phones can open, then print the **Labels**.

Viewers can look at everything. Editors can also change it. The currency for prices is in `client.toml`.

## Know the limits

- It doesn't send orders. It writes the text, and you paste it into an email.
- The value of the stock uses the price in each item, not what you paid for each delivery. Ask your accountant before using it for the books.
- There are no serial numbers, batches or expiry dates.
- A delivery is booked in the unit of the item. It doesn't convert boxes into pieces.
- QR codes lead to this program. It doesn't read the barcodes that are already on products.
- All prices are in one currency, without tax.
- It isn't connected to invoicing. Selling something doesn't take it from the stock by itself.

## Run it on Windows

You need [Rust](https://rustup.rs) and nothing else. The first build downloads the right toolchain and takes a few minutes.

```powershell
cargo run --release
```

Open <http://127.0.0.1:8080> and create the admin account.

## Run it on Linux

The Linux build has not been tested yet. It needs a C compiler, `pkg-config` and the OpenSSL headers.

```sh
RUSTUP_TOOLCHAIN=stable cargo run --release
```

## Set it up for a client

1. Copy this repository.
2. Edit `client.toml`: name, colours, time zone, and which apps are on.
3. Replace `branding/logo.svg`.
4. Start it and create the admin account **before** the site is reachable from the internet. Until then, the first visitor could create it.
5. Put it behind a web server that provides HTTPS, pass on the original `Host` header, and set `secure_cookies = true`.

Back up the `data` folder while the program is stopped. It holds everything.

## Test it

```powershell
cargo test
```

The tests start the real server on a free port and use it like a browser would.

## More apps

This project is made from [rust-client-starter](https://github.com/txrunx/rust-client-starter), which has all apps together in one dashboard.
