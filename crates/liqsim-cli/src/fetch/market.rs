//! Markets from `meta` and `metaAndAssetCtxs`. A HIP-3 market's name carries its dex (`xyz:NVDA`), and the
//! dex has to be named in the request to see it.

use anyhow::{Context, Result, bail};
use serde_json::{Value, json};

use super::{Info, number, unexpected};

/// One market's state.
#[derive(Debug, PartialEq)]
pub struct Market {
    /// Mark price.
    pub mark: f64,
    /// Maximum leverage.
    pub max_leverage: f64,
    /// Hyperliquid's `openInterest`: the size of every open position, long and short, in base units. It
    /// counts both sides: an opening trade of one unit between two new positions adds two.
    pub open_interest: f64,
}

impl Market {
    /// Open interest on each side, USD at the mark: half of Hyperliquid's figure.
    pub fn open_interest_usd_each_side(&self) -> f64 {
        self.open_interest * self.mark / 2.0
    }
}

/// The dex a market trades on: the prefix of a HIP-3 name, none for the main dex.
pub fn dex(coin: &str) -> Option<&str> {
    coin.split_once(':').map(|(d, _)| d)
}

/// A `meta` or `metaAndAssetCtxs` request, for `dex` if given.
fn request(kind: &str, dex: Option<&str>) -> Value {
    let mut body = json!({ "type": kind });
    if let Some(d) = dex {
        body["dex"] = json!(d);
    }
    body
}

fn universe(meta: &Value) -> Result<&Vec<Value>> {
    meta["universe"]
        .as_array()
        .ok_or_else(|| unexpected("a meta with a universe", meta))
}

fn delisted(asset: &Value) -> bool {
    asset["isDelisted"].as_bool() == Some(true)
}

/// Every market listed on `dex` (the main dex if none) and its maximum leverage, delisted ones left out.
pub fn listed(info: &dyn Info, dex: Option<&str>) -> Result<Vec<(String, f64)>> {
    let body = request("meta", dex);
    let meta = info.post(&body)?;
    let parse = || -> Result<Vec<(String, f64)>> {
        universe(&meta)?
            .iter()
            .filter(|a| !delisted(a))
            .map(|a| match (a["name"].as_str(), a["maxLeverage"].as_f64()) {
                (Some(name), Some(lev)) if lev >= 1.0 => Ok((name.to_string(), lev)),
                _ => Err(unexpected("a market with a name and a maxLeverage", a)),
            })
            .collect()
    };
    parse().with_context(|| format!("markets in {body}"))
}

/// `coin`'s mark, maximum leverage and open interest, from its dex's `metaAndAssetCtxs`.
pub fn market(info: &dyn Info, coin: &str) -> Result<Market> {
    let body = request("metaAndAssetCtxs", dex(coin));
    let v = info.post(&body)?;
    find(&v, coin).with_context(|| format!("{coin} in {body}"))
}

/// `[meta, contexts]`, where the i-th context belongs to the i-th market of the meta's universe.
fn find(v: &Value, coin: &str) -> Result<Market> {
    let Some([meta, Value::Array(contexts)]) = v.as_array().map(Vec::as_slice) else {
        return Err(unexpected("[meta, asset contexts]", v));
    };
    let universe = universe(meta)?;
    let Some(i) = universe.iter().position(|a| a["name"] == coin) else {
        bail!(
            "Hyperliquid lists no market {coin:?} (a HIP-3 market is named with its dex, e.g. xyz:NVDA)"
        );
    };
    let asset = &universe[i];
    if delisted(asset) {
        bail!("{coin} is delisted");
    }
    let ctx = contexts
        .get(i)
        .ok_or_else(|| unexpected("a context for every market", v))?;
    let mark = number(&ctx["markPx"]).filter(|m| *m > 0.0);
    let open_interest = number(&ctx["openInterest"]).filter(|o| *o >= 0.0);
    let max_leverage = asset["maxLeverage"].as_f64().filter(|l| *l >= 1.0);
    match (mark, max_leverage, open_interest) {
        (Some(mark), Some(max_leverage), Some(open_interest)) => Ok(Market {
            mark,
            max_leverage,
            open_interest,
        }),
        _ => Err(unexpected(
            "a market with maxLeverage, and a context with markPx and openInterest",
            &json!([asset, ctx]),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::super::fake::Fake;
    use super::*;

    /// A HIP-3 dex's `metaAndAssetCtxs`, trimmed to three markets, one delisted.
    fn xyz() -> Value {
        json!([
            {
                "universe": [
                    {"szDecimals": 4, "name": "xyz:XYZ100", "maxLeverage": 30, "marginTableId": 30},
                    {"szDecimals": 3, "name": "xyz:OLD", "maxLeverage": 5, "marginTableId": 5, "isDelisted": true},
                    {"szDecimals": 3, "name": "xyz:NVDA", "maxLeverage": 10, "marginTableId": 10,
                     "growthMode": "enabled"}
                ],
                "marginTables": [],
                "collateralToken": 0
            },
            [
                {"funding": "0.0000125", "openInterest": "11995.3858", "markPx": "27584.0", "midPx": "27583.5",
                 "oraclePx": "27591.0", "premium": "-0.0002", "prevDayPx": "27218.0", "dayNtlVlm": "1.0",
                 "impactPxs": ["27583.0", "27584.0"], "dayBaseVlm": "1.0"},
                {"funding": "0.0", "openInterest": "0.0", "markPx": "1.0", "midPx": null, "oraclePx": "1.0",
                 "premium": null, "prevDayPx": "1.0", "dayNtlVlm": "0.0", "impactPxs": null, "dayBaseVlm": "0.0"},
                {"funding": "0.00000625", "openInterest": "2584895.144", "markPx": "149.97", "midPx": "149.985",
                 "oraclePx": "149.91", "premium": "0.00047", "prevDayPx": "150.41", "dayNtlVlm": "3.3e8",
                 "impactPxs": ["149.971", "149.99"], "dayBaseVlm": "2220709.406"}
            ]
        ])
    }

    #[test]
    fn a_hip3_market_is_asked_for_on_its_dex() {
        let info = Fake::new(|_: &Value| xyz());
        let m = market(&info, "xyz:NVDA").unwrap();
        assert_eq!(
            m,
            Market {
                mark: 149.97,
                max_leverage: 10.0,
                open_interest: 2_584_895.144
            }
        );
        assert_eq!(
            info.seen.borrow()[0],
            json!({"type": "metaAndAssetCtxs", "dex": "xyz"})
        );
        assert!((m.open_interest_usd_each_side() - 2_584_895.144 * 149.97 / 2.0).abs() < 1e-6);
    }

    #[test]
    fn a_main_dex_market_is_asked_for_without_a_dex() {
        let info = Fake::new(|_: &Value| {
            let mut v = xyz();
            v[0]["universe"][0]["name"] = json!("BTC");
            v
        });
        let m = market(&info, "BTC").unwrap();
        assert!((m.mark - 27584.0).abs() < 1e-9);
        assert_eq!(info.seen.borrow()[0], json!({"type": "metaAndAssetCtxs"}));
    }

    #[test]
    fn missing_and_delisted_markets_are_errors() {
        let info = Fake::new(|_: &Value| xyz());
        let err = market(&info, "NVDA").unwrap_err();
        assert!(format!("{err:#}").contains("lists no market"), "{err:#}");
        let err = market(&info, "xyz:OLD").unwrap_err();
        assert!(format!("{err:#}").contains("delisted"), "{err:#}");
    }

    #[test]
    fn listed_markets_leave_out_the_delisted() {
        let info = Fake::new(|_: &Value| xyz()[0].clone());
        let got = listed(&info, Some("xyz")).unwrap();
        assert_eq!(
            got,
            vec![
                ("xyz:XYZ100".to_string(), 30.0),
                ("xyz:NVDA".to_string(), 10.0)
            ]
        );
        assert_eq!(info.seen.borrow()[0], json!({"type": "meta", "dex": "xyz"}));
    }

    #[test]
    fn the_dex_is_the_prefix() {
        assert_eq!(dex("xyz:NVDA"), Some("xyz"));
        assert_eq!(dex("BTC"), None);
    }
}
