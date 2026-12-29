//! Read-only personal account projection. Receipt totals may include team charges.
use flowy_account::ModelCallItem;
use serde::Serialize;

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Usage {
    scope: &'static str,
    period: &'static str,
    time_zone: Option<String>,
    as_of: Option<String>,
    balance: Metric,
    spent: Metric,
    input_tokens: Metric,
    output_tokens: Metric,
    cached_tokens: Metric,
}

#[derive(Serialize)]
struct Metric {
    state: &'static str,
    #[serde(serialize_with = "as_decimal")]
    value: Option<i64>,
}

fn as_decimal<S: serde::Serializer>(
    number: &Option<i64>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    number.map(|n| n.to_string()).serialize(serializer)
}

impl Metric {
    fn new(count: Option<i64>, complete: bool) -> Self {
        let value = count.filter(|n| *n >= 0);
        let state = if value.is_none() {
            "unknown"
        } else if complete {
            "complete"
        } else {
            "partial"
        };
        Self { state, value }
    }
}

impl Usage {
    pub fn from_balance(balance: Option<i64>) -> Self {
        Self {
            scope: "personal",
            period: "month",
            time_zone: None,
            as_of: None,
            balance: Metric::new(balance, true),
            spent: Metric::new(None, false),
            input_tokens: Metric::new(None, false),
            output_tokens: Metric::new(None, false),
            cached_tokens: Metric::new(None, false),
        }
    }

    /// Rows are for one account and a single time window. Partial rows
    /// cannot establish a zero or a complete cache hit rate.
    pub fn with_calls(
        mut self,
        rows: &[ModelCallItem],
        complete: bool,
    ) -> Self {
        if rows.is_empty() && !complete {
            return self;
        }
        let sum = |field: fn(&ModelCallItem) -> Option<i64>| {
            Metric::new(
                rows.iter().try_fold(0_i64, |total, row| {
                    total.checked_add(field(row).filter(|n| *n >= 0)?)
                }),
                complete,
            )
        };
        self.input_tokens = sum(|row| row.prompt_tokens);
        self.output_tokens = sum(|row| row.completion_tokens);
        self.cached_tokens = sum(|row| {
            let input = row.prompt_tokens?;
            row.cache_tokens.filter(|n| *n <= input)
        });
        self
    }

    pub fn total_tokens(&self) -> Option<String> {
        Some(
            self.input_tokens
                .value?
                .checked_add(self.output_tokens.value?)?
                .to_string(),
        )
    }

    pub fn uncached_tokens(&self) -> Option<String> {
        Some(
            self.input_tokens
                .value?
                .checked_sub(self.cached_tokens.value?)?
                .to_string(),
        )
    }

    pub fn cache_hit_percent(&self) -> Option<u8> {
        if self.cached_tokens.state != "complete" {
            return None;
        }
        let prompt = i128::from(self.input_tokens.value?);
        let cached = i128::from(self.cached_tokens.value?);
        u8::try_from((cached * 100 + prompt / 2).checked_div(prompt)?).ok()
    }
}
