// Copyright (c) 2026 arumes31
//
// Permission is hereby granted, free of charge, to any person obtaining a copy
// of this software and associated documentation files (the "Software"), to deal
// in the Software without restriction, including without limitation the rights
// to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
// copies of the Software, and to permit persons to whom the Software is
// furnished to do so, subject to the following conditions:
//
// The above copyright notice and this permission notice shall be included in
// all copies or substantial portions of the Software.
//
// THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
// IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
// FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
// AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
// LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
// OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
// SOFTWARE.

//! internal/models: the structs handlers hand to templates, converted to template
//! values under their Go field names. Methods templates call become keys
//! (PortfolioItem.GetCustomPrice).
use crate::gotmpl::V;
use rust_decimal::Decimal;

#[derive(Debug, Clone, Default)]
pub struct Card {
    pub id: String,
    pub name: String,
    pub set: String,
    pub set_code: String,
    pub collector_number: String,
    pub localized_names: Vec<String>,
    pub price_usd: Decimal,
    pub price_eur: Decimal,
    pub price_variant: String,
    pub price_usd_valid: bool,
    pub price_eur_valid: bool,
    pub image_url: String,
    pub change_24h: f64,
    pub variant: String,
    pub language: String,
    pub game: String,
    pub rarity: String,
    pub source_id: String,
    pub source_card_id: String,
    pub catalog_active: Option<bool>,
    pub phash: Option<i64>,
    pub set_total: i64,
}

impl Card {
    pub fn is_catalog_active(&self) -> bool {
        self.catalog_active.unwrap_or(true)
    }

    pub fn to_v(&self) -> V {
        V::map()
            .set("ID", self.id.as_str())
            .set("Name", self.name.as_str())
            .set("Set", self.set.as_str())
            .set("SetCode", self.set_code.as_str())
            .set("CollectorNumber", self.collector_number.as_str())
            .set("LocalizedNames", self.localized_names.iter().map(|s| V::from(s.as_str())).collect::<Vec<_>>())
            .set("PriceUSD", self.price_usd)
            .set("PriceEUR", self.price_eur)
            .set("PriceVariant", self.price_variant.as_str())
            .set("PriceUSDValid", self.price_usd_valid)
            .set("PriceEURValid", self.price_eur_valid)
            .set("ImageURL", self.image_url.as_str())
            .set("Change24h", self.change_24h)
            .set("Variant", self.variant.as_str())
            .set("Language", self.language.as_str())
            .set("Game", self.game.as_str())
            .set("Rarity", self.rarity.as_str())
            .set("CatalogActive", self.catalog_active)
            .set("Phash", self.phash)
            .set("SetTotal", self.set_total)
    }
}

#[derive(Debug, Clone, Default)]
pub struct PortfolioItem {
    pub id: String,
    pub user_id: String,
    pub card_id: String,
    pub condition: String,
    pub format: String,
    pub grade: String,
    pub grading_company: String,
    pub notes: String,
    pub is_public: bool,
    pub custom_price: Option<f64>,
    pub language: String,
    /// time.Time's String() form, as templates would print it.
    pub created_at: String,
    pub binder_id: String,
    pub photo_url: String,
    pub photo_version: i64,
    pub card: Card,
}

impl PortfolioItem {
    pub fn get_custom_price(&self) -> f64 {
        self.custom_price.unwrap_or(0.0)
    }

    pub fn to_v(&self) -> V {
        V::map()
            .set("ID", self.id.as_str())
            .set("UserID", self.user_id.as_str())
            .set("CardID", self.card_id.as_str())
            .set("Condition", self.condition.as_str())
            .set("Format", self.format.as_str())
            .set("Grade", self.grade.as_str())
            .set("GradingCompany", self.grading_company.as_str())
            .set("Notes", self.notes.as_str())
            .set("IsPublic", self.is_public)
            // Go *float64: a non-nil pointer is truthy even at 0; templates only test it.
            .set("CustomPrice", self.custom_price.is_some())
            .set("GetCustomPrice", self.get_custom_price())
            .set("Language", self.language.as_str())
            .set("CreatedAt", self.created_at.as_str())
            .set("BinderID", self.binder_id.as_str())
            .set("PhotoURL", self.photo_url.as_str())
            .set("PhotoVersion", self.photo_version)
            .set("Card", self.card.to_v())
    }
}

#[derive(Debug, Clone, Default)]
pub struct WantlistItem {
    pub id: String,
    pub user_id: String,
    pub card_id: String,
    pub target_price: f64,
    pub notes: String,
    pub created_at: String,
    pub card: Card,
}

impl WantlistItem {
    pub fn to_v(&self) -> V {
        V::map()
            .set("ID", self.id.as_str())
            .set("UserID", self.user_id.as_str())
            .set("CardID", self.card_id.as_str())
            .set("TargetPrice", self.target_price)
            .set("Notes", self.notes.as_str())
            .set("CreatedAt", self.created_at.as_str())
            .set("Card", self.card.to_v())
    }
}

/// Only the tests build ErrorCard today; the misprint handlers render rows directly.
#[cfg_attr(not(test), allow(dead_code))]
#[derive(Debug, Clone, Default)]
pub struct ErrorCard {
    pub id: String,
    pub card_id: String,
    pub error_type: String,
    pub description: String,
    pub estimated_value_multiplier: f64,
    pub submitted_by: String,
    pub image_url: String,
    pub created_at: String,
    pub card: Card,
}

impl ErrorCard {
    #[cfg_attr(not(test), allow(dead_code))]
    pub fn to_v(&self) -> V {
        V::map()
            .set("ID", self.id.as_str())
            .set("CardID", self.card_id.as_str())
            .set("ErrorType", self.error_type.as_str())
            .set("Description", self.description.as_str())
            .set("EstimatedValueMultiplier", self.estimated_value_multiplier)
            .set("SubmittedBy", self.submitted_by.as_str())
            .set("ImageURL", self.image_url.as_str())
            .set("CreatedAt", self.created_at.as_str())
            .set("Card", self.card.to_v())
    }
}
