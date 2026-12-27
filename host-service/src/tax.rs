//! Resolve configured tax policies on the business date, not the system clock.
//! No statutory rate defaults. Used by the effective-dated purchase posting command.
use chrono::NaiveDate;
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct TaxRule {
    pub company_id: Uuid,
    pub id: Uuid,
    pub code: String,
    pub version: i32,
    pub effective_from: NaiveDate,
    pub effective_to: NaiveDate,
    pub rate_bps: i32,
    pub classification: String,
    pub legal_reference: String,
}

#[derive(Debug, thiserror::Error)]
pub enum TaxPolicyError {
    #[error("no configured tax rule for the company, code and business date")]
    Missing,
    #[error("multiple effective tax rules; posting must not proceed")]
    Ambiguous,
    #[error("tax rule database operation failed")]
    Database(#[from] sqlx::Error),
}

pub async fn resolve_tax_rule(
    tx: &mut Transaction<'_, Postgres>,
    company: Uuid,
    code: &str,
    business_date: NaiveDate,
) -> Result<TaxRule, TaxPolicyError> {
    let rules = sqlx::query_as::<_, TaxRule>(
        "SELECT company_id,id,code,version,effective_from,effective_to,rate_bps,classification,legal_reference
         FROM tax_rules WHERE company_id=$1 AND code=$2 AND effective_from <= $3 AND $3 < effective_to
         ORDER BY version LIMIT 2 FOR SHARE"
    )
    .bind(company).bind(code).bind(business_date)
    .fetch_all(&mut **tx).await?;
    match rules.len() {
        0 => Err(TaxPolicyError::Missing),
        1 => Ok(rules.into_iter().next().ok_or(TaxPolicyError::Missing)?),
        _ => Err(TaxPolicyError::Ambiguous),
    }
}
