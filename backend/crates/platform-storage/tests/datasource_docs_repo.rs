//! §54 storage regressions against a real PostgreSQL instance.
//!
//! Skipped unless `TEST_DATABASE_URL` is set, matching `repos.rs`.

use platform_storage::{
    migrator, ArchiveOutcome, CreateRevisionOutcome, DatasourceDocRepo, DocStatus, NewDocRevision,
    NewDocTable, NewTenant, PublishOutcome, TenantRepo,
};
use sqlx::PgPool;

async fn setup() -> Option<PgPool> {
    let url = std::env::var("TEST_DATABASE_URL").ok()?;
    let pool = PgPool::connect(&url).await.ok()?;
    migrator().run(&pool).await.ok()?;
    Some(pool)
}

fn uid() -> String {
    uuid::Uuid::new_v4().to_string()
}

async fn seed_source(pool: &PgPool) -> (String, String) {
    let tenant = format!("docs-tenant-{}", &uid()[..8]);
    TenantRepo::new(pool.clone())
        .create(NewTenant::new(tenant.clone(), "Docs"))
        .await
        .expect("create tenant");
    let datasource = format!("docs-ds-{}", &uid()[..8]);
    sqlx::query(
        "INSERT INTO datasources (id, tenant_id, name, db_type, credential_ref, pool_config) \
         VALUES ($1, $2, $1, 'sqlite', '{}'::jsonb, '{}'::jsonb)",
    )
    .bind(&datasource)
    .bind(&tenant)
    .execute(pool)
    .await
    .expect("insert datasource");
    (tenant, datasource)
}

fn table(name: &str) -> NewDocTable {
    NewDocTable {
        schema_name: "main".into(),
        table_name: name.into(),
        table_type: Some("BASE TABLE".into()),
        summary: format!("main.{name}: 1 columns"),
        content_md: format!("# main.{name}\n"),
    }
}

#[tokio::test]
async fn one_generating_one_published_and_publish_archives_the_old_version() {
    let Some(pool) = setup().await else {
        return;
    };
    let (tenant, datasource) = seed_source(&pool).await;
    let repo = DatasourceDocRepo::new(pool.clone());

    let first = NewDocRevision {
        id: uid(),
        tenant_id: tenant.clone(),
        datasource_id: datasource.clone(),
        source_fingerprint: "pending".into(),
        created_by: None,
    };
    assert_eq!(
        repo.create_generating(&first).await.unwrap(),
        CreateRevisionOutcome::Created
    );
    let duplicate = NewDocRevision {
        id: uid(),
        tenant_id: tenant.clone(),
        datasource_id: datasource.clone(),
        source_fingerprint: "pending".into(),
        created_by: None,
    };
    assert_eq!(
        repo.create_generating(&duplicate).await.unwrap(),
        CreateRevisionOutcome::AlreadyGenerating,
        "one_generating is a database constraint"
    );

    assert!(repo
        .complete_generation(
            &first.id,
            "# overview",
            &[table("users")],
            false,
            "sha256:one",
            "deterministic",
            None,
            None,
            None,
        )
        .await
        .unwrap());
    assert_eq!(
        repo.publish(&tenant, &datasource, &first.id, Some("tester"))
            .await
            .unwrap(),
        PublishOutcome::Published
    );
    assert_eq!(
        repo.get(&tenant, &datasource, &first.id)
            .await
            .unwrap()
            .unwrap()
            .status_enum(),
        Some(DocStatus::Published)
    );
    assert_eq!(
        repo.archive(&tenant, &datasource, &first.id).await.unwrap(),
        ArchiveOutcome::Published,
        "published docs must be replaced, not archived"
    );

    let second = NewDocRevision {
        id: uid(),
        tenant_id: tenant.clone(),
        datasource_id: datasource.clone(),
        source_fingerprint: "pending".into(),
        created_by: None,
    };
    assert_eq!(
        repo.create_generating(&second).await.unwrap(),
        CreateRevisionOutcome::Created
    );
    assert!(repo
        .complete_generation(
            &second.id,
            "# overview 2",
            &[table("users"), table("orders")],
            false,
            "sha256:two",
            "deterministic",
            None,
            None,
            None,
        )
        .await
        .unwrap());
    assert_eq!(
        repo.publish(&tenant, &datasource, &second.id, None)
            .await
            .unwrap(),
        PublishOutcome::Published
    );

    assert_eq!(
        repo.get(&tenant, &datasource, &first.id)
            .await
            .unwrap()
            .unwrap()
            .status_enum(),
        Some(DocStatus::Archived)
    );
    let published = repo
        .published(&tenant, &datasource)
        .await
        .unwrap()
        .expect("one published revision");
    assert_eq!(published.id, second.id);
    assert_eq!(published.table_count, 2);
    assert_eq!(
        repo.list_tables(&second.id).await.unwrap().len(),
        2,
        "table set is replaced on completion"
    );
}

#[tokio::test]
async fn stale_generating_revisions_are_swept_to_failed() {
    let Some(pool) = setup().await else {
        return;
    };
    let (tenant, datasource) = seed_source(&pool).await;
    let repo = DatasourceDocRepo::new(pool.clone());

    let revision = NewDocRevision {
        id: uid(),
        tenant_id: tenant.clone(),
        datasource_id: datasource.clone(),
        source_fingerprint: "pending".into(),
        created_by: None,
    };
    assert_eq!(
        repo.create_generating(&revision).await.unwrap(),
        CreateRevisionOutcome::Created
    );
    let swept = repo.fail_stale_generating(0).await.unwrap();
    assert!(swept >= 1, "the seeded generation must be swept");

    let stored = repo
        .get(&tenant, &datasource, &revision.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.status_enum(), Some(DocStatus::Failed));
    assert_eq!(stored.error.as_deref(), Some("generation interrupted"));
}
