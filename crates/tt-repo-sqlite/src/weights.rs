//! Tests of `tt_sql`'s weights queries, run through the server's repo on this
//! build's schema. The queries themselves are in `tt-sql`.

use crate::SqliteRepo;
use chrono::Utc;
use tt_core::season::WeightOverrides;

#[cfg(test)]
mod tests {
    use super::*;
    use tt_repo::Repo;

    #[tokio::test]
    async fn overrides_are_replaced_whole() {
        let repo = SqliteRepo::connect("sqlite::memory:").expect("connect");
        crate::migrate::apply(&repo).await.expect("migrate");
        assert!(repo.weight_overrides().await.unwrap().is_empty());

        let mut first = WeightOverrides::new();
        first.set("launched", "__each", 3);
        first.set("flower_role", "placed_bottom_nectar", 10);
        repo.replace_weight_overrides(&first, Utc::now())
            .await
            .unwrap();
        assert_eq!(repo.weight_overrides().await.unwrap(), first);

        // Saving the form again replaces everything: the FLOWER role went back to its
        // default, so it is no longer stored.
        let mut second = WeightOverrides::new();
        second.set("launched", "__each", 5);
        repo.replace_weight_overrides(&second, Utc::now())
            .await
            .unwrap();
        assert_eq!(repo.weight_overrides().await.unwrap(), second);

        repo.replace_weight_overrides(&WeightOverrides::new(), Utc::now())
            .await
            .unwrap();
        assert!(repo.weight_overrides().await.unwrap().is_empty());
    }
}
