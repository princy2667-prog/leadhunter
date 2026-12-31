//! Email templates: fills `{business}`, `{employee}`, `{improvements}`, `{why_website}`.

use crate::domain::lead::Lead;

pub const DEFAULT_NAME: &str = "First contact";
pub const DEFAULT_SUBJECT: &str = "Website for {business}";
pub const DEFAULT_BODY: &str = "Hello {business} team,

I came across your business on Google Maps and noticed a few things that may be costing you customers:
{why_website}
{improvements}

We build fast, mobile-friendly websites for local businesses. Could I show you a free sample this week?

Regards,
{employee}";

fn bullets(items: &[String]) -> String {
    items.iter().map(|i| format!("- {i}")).collect::<Vec<_>>().join("\n")
}

/// Fills the four placeholders; anything else in braces is left as written.
pub fn render(text: &str, lead: &Lead, employee: &str) -> String {
    text.replace("{business}", &lead.listing.name)
        .replace("{employee}", employee)
        .replace("{improvements}", &bullets(&lead.website_improvements))
        .replace("{why_website}", &bullets(&lead.website_needed_reasons))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::application::analyzer::build_lead;
    use crate::domain::listing::BusinessListing;

    #[test]
    fn render_fills_placeholders() {
        let listing = BusinessListing { name: "Smile Dental".into(), maps_url: "m".into(), ..Default::default() };
        let mut lead = build_lead("j", listing, None, &[]);
        lead.website_needed_reasons = vec!["No website on Google".into(), "Customers can't book online".into()];
        let text = "Hi {business},\n{why_website}\nFixes:\n{improvements}\n— {employee} {unknown}";
        assert_eq!(
            render(text, &lead, "Ravi"),
            "Hi Smile Dental,\n- No website on Google\n- Customers can't book online\nFixes:\n\n— Ravi {unknown}"
        );
    }
}
