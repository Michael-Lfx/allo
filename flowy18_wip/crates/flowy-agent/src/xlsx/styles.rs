//! Number formats that stay readable by the existing spreadsheet verifier.

use rust_xlsxwriter::{Color, Format};

use super::schema::ColumnFormat;

pub(super) struct Formats {
    header: Format,
    general: Format,
    integer: Format,
    currency: Format,
    percent: Format,
    date: Format,
    text: Format,
}

impl Formats {
    pub(super) fn new() -> Self {
        Self {
            header: Format::new()
                .set_bold()
                .set_background_color(Color::RGB(0x00D6_E3F0)),
            general: Format::new(),
            integer: Format::new().set_num_format("0"),
            currency: Format::new().set_num_format("#,##0.00"),
            percent: Format::new().set_num_format("0.00%"),
            date: Format::new().set_num_format("yyyy-mm-dd"),
            text: Format::new().set_num_format("@"),
        }
    }

    pub(super) const fn header(&self) -> &Format {
        &self.header
    }

    pub(super) const fn text(&self) -> &Format {
        &self.text
    }

    pub(super) const fn for_column(&self, format: ColumnFormat) -> &Format {
        match format {
            ColumnFormat::Text => &self.text,
            ColumnFormat::Number => &self.general,
            ColumnFormat::Integer => &self.integer,
            ColumnFormat::Currency => &self.currency,
            ColumnFormat::Percent => &self.percent,
            ColumnFormat::Date => &self.date,
        }
    }

    pub(super) const fn for_formula(&self, format: ColumnFormat) -> &Format {
        match format {
            ColumnFormat::Text => &self.general,
            other => self.for_column(other),
        }
    }
}
