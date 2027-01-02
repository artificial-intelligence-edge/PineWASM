//! A constructed ticker carries the underlying symbol and its modifiers.
//! Decode only the versioned form. In an ordinary symbol the text before
//! the colon is the exchange, even if it looks like a chart constructor.

use pinewasm_hir::TickerFunc;

const PREFIX: &str = "@ticker1+";

#[derive(Default)]
struct Id {
    prefix: String,
    ticker: String,
    session: String,
    adjustment: String,
    back: Option<bool>,
    settlement: Option<bool>,
    chart: Option<(TickerFunc, Vec<String>)>,
}

fn escaped(value: &str, out: &mut String) {
    for ch in value.chars() {
        match ch {
            '%' => out.push_str("%25"),
            '|' => out.push_str("%7C"),
            '/' => out.push_str("%2F"),
            ch => out.push(ch),
        }
    }
}

fn unescaped(value: &str) -> Option<String> {
    if value.contains('/') {
        return None;
    }
    let mut chunks = value.split('%');
    let mut out = chunks.next()?.to_owned();
    for chunk in chunks {
        out.push(match chunk.get(..2)? {
            "25" => '%',
            "7C" => '|',
            "2F" => '/',
            _ => return None,
        });
        out.push_str(&chunk[2..]);
    }
    Some(out)
}

fn setting(flag: Option<bool>) -> &'static str {
    match flag {
        None => "",
        Some(true) => "on",
        Some(false) => "off",
    }
}

fn parse_setting(text: &str) -> Result<Option<bool>, ()> {
    match text {
        "" => Ok(None),
        "on" => Ok(Some(true)),
        "off" => Ok(Some(false)),
        _ => Err(()),
    }
}

fn replace_setting(flag: &mut Option<bool>, namespace: &str, token: &str) -> Option<()> {
    if !token.is_empty() {
        let value = token.strip_prefix(namespace)?;
        if value != "inherit" {
            *flag = Some(parse_setting(value).ok()??);
        }
    }
    Some(())
}

fn chart_shape(kind: TickerFunc, args: &[String]) -> bool {
    let number = |text: &str| text.parse::<f64>().is_ok_and(f64::is_finite);
    let count = |text: &str| text.parse::<i64>().is_ok();
    match (kind, args) {
        (TickerFunc::Heikinashi, []) => true,
        (TickerFunc::Kagi, [n] | [n, _]) => number(n),
        (TickerFunc::Linebreak, [n]) => count(n),
        (TickerFunc::Pointfigure, [_, _, n, reversal]) => number(n) && count(reversal),
        (TickerFunc::Renko, [_, n]) => number(n),
        (TickerFunc::Renko, [_, n, wick] | [_, n, wick, _]) => {
            number(n) && matches!(wick.as_str(), "true" | "false")
        }
        _ => false,
    }
}

impl Id {
    fn of(symbol: &str) -> Self {
        Self::decode(symbol).unwrap_or_else(|| {
            let (prefix, ticker) = symbol
                .split_once(':')
                .filter(|(p, _)| !p.is_empty())
                .unwrap_or(("", symbol));
            Self {
                prefix: prefix.into(),
                ticker: ticker.into(),
                ..Self::default()
            }
        })
    }

    fn decode(symbol: &str) -> Option<Self> {
        // Seven fixed fields plus at most four chart arguments. Cap the
        // number of substrings before allocating, even for malformed IDs.
        let mut fields = symbol.strip_prefix(PREFIX)?.splitn(12, '|');
        let prefix = unescaped(fields.next()?)?;
        let ticker = unescaped(fields.next()?)?;
        let session = unescaped(fields.next()?)?;
        let adjustment = unescaped(fields.next()?)?;
        let back = parse_setting(fields.next()?).ok()?;
        let settlement = parse_setting(fields.next()?).ok()?;
        let chart = match fields.next()? {
            "" if fields.next().is_none() => None,
            name => {
                use TickerFunc::{Heikinashi, Kagi, Linebreak, Pointfigure, Renko};
                let kind = [Heikinashi, Kagi, Linebreak, Pointfigure, Renko]
                    .into_iter()
                    .find(|k| k.canonical_prefix() == name)?;
                let args = fields.map(unescaped).collect::<Option<Vec<_>>>()?;
                if !chart_shape(kind, &args) {
                    return None;
                }
                Some((kind, args))
            }
        };
        Some(Self {
            prefix,
            ticker,
            session,
            adjustment,
            back,
            settlement,
            chart,
        })
    }

    /// The ordinary spelling, when it says everything: no option or chart
    /// kind is set, and it splits into the same exchange and ticker again.
    fn plain(&self) -> Option<String> {
        if self.chart.is_some()
            || self.back.is_some()
            || self.settlement.is_some()
            || !self.session.is_empty()
            || !self.adjustment.is_empty()
        {
            return None;
        }
        let text = if self.prefix.is_empty() {
            self.ticker.clone()
        } else {
            format!("{}:{}", self.prefix, self.ticker)
        };
        let again = Self::of(&text);
        (!text.starts_with(PREFIX) && again.prefix == self.prefix && again.ticker == self.ticker)
            .then_some(text)
    }

    fn encode(&self) -> String {
        if let Some(plain) = self.plain() {
            return plain;
        }
        let mut out = PREFIX.to_owned();
        for text in [
            self.prefix.as_str(),
            &self.ticker,
            &self.session,
            &self.adjustment,
            setting(self.back),
            setting(self.settlement),
        ] {
            escaped(text, &mut out);
            out.push('|');
        }
        if let Some((kind, args)) = &self.chart {
            out.push_str(kind.canonical_prefix());
            for text in args {
                out.push('|');
                escaped(text, &mut out);
            }
        }
        out
    }

    fn modify(&mut self, args: &[String]) -> Option<()> {
        if let Some(session) = args.first().filter(|s| !s.is_empty()) {
            self.session.clone_from(session);
        }
        if let Some(adjustment) = args.get(1).filter(|s| !s.is_empty()) {
            self.adjustment.clone_from(adjustment);
        }
        if let Some(back) = args.get(2) {
            replace_setting(&mut self.back, "backadjustment.", back)?;
        }
        if let Some(settlement) = args.get(3) {
            replace_setting(&mut self.settlement, "settlement_as_close.", settlement)?;
        }
        Some(())
    }
}

/// Extract the exchange prefix or ticker from a plain or constructed symbol.
pub(super) fn part(symbol: &str, prefix: bool) -> Option<String> {
    if let Some(id) = Id::decode(symbol) {
        if prefix {
            return (!id.prefix.is_empty()).then_some(id.prefix);
        }
        return Some(id.ticker);
    }
    match symbol.split_once(':') {
        Some((p, t)) => Some(if prefix { p } else { t }.into()),
        None => (!prefix).then(|| symbol.into()),
    }
}

/// Compose a ticker from checked, positionally bound arguments. Empty gaps
/// denote omitted options. No prices or exchange-specific defaults are inferred.
pub(super) fn compose(kind: TickerFunc, args: &[String]) -> Option<String> {
    let (symbol, rest) = args.split_first()?;
    let id = match kind {
        TickerFunc::Standard => {
            return Some(match Id::decode(symbol) {
                Some(id) if !id.prefix.is_empty() => format!("{}:{}", id.prefix, id.ticker),
                Some(id) => id.ticker,
                None => symbol.clone(),
            })
        }
        TickerFunc::New => {
            let (ticker, options) = rest.split_first()?;
            let mut id = Id {
                prefix: symbol.clone(),
                ticker: ticker.clone(),
                ..Id::default()
            };
            id.modify(options)?;
            id
        }
        TickerFunc::Modify => {
            let mut id = Id::of(symbol);
            id.modify(rest)?;
            id
        }
        TickerFunc::Inherit => {
            let target = rest.first()?;
            let Some(id) = Id::decode(symbol) else {
                return Some(target.clone());
            };
            let mut target = Id::of(target);
            if !id.session.is_empty() {
                target.session = id.session;
            }
            if !id.adjustment.is_empty() {
                target.adjustment = id.adjustment;
            }
            target.back = id.back.or(target.back);
            target.settlement = id.settlement.or(target.settlement);
            target.chart = id.chart.or(target.chart);
            target
        }
        _ if chart_shape(kind, rest) => {
            // A ticker has one chart construction. Its base and adjustments
            // survive applying another construction.
            let mut id = Id::of(symbol);
            id.chart = Some((kind, rest.to_vec()));
            id
        }
        _ => return None,
    };
    Some(id.encode())
}
