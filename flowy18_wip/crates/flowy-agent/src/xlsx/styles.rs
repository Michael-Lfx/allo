//! Number formats that stay readable by the existing spreadsheet verifier.

use rust_xlsxwriter::{Color, Format};

use super::schema::ColumnFormat;

impl ColumnFormat {
    pub(crate) const fn code(self) -> &'static str {
        match self {
            Self::Text => "@",
            Self::Number => "General",
            Self::Integer => "0",
            Self::Currency => "#,##0.00",
            Self::Percent => "0.00%",
            Self::Date => "yyyy-mm-dd",
            Self::Time => "hh:mm:ss",
            Self::Datetime => "yyyy-mm-dd hh:mm:ss",
            Self::Duration => "[h]:mm:ss",
        }
    }
    pub(super) fn base(self) -> Format {
        if self == Self::Number {
            Format::new()
        } else {
            Format::new().set_num_format(self.code())
        }
    }
}
pub(super) fn header() -> Format {
    Format::new()
        .set_bold()
        .set_background_color(Color::RGB(0x00D6_E3F0))
}
