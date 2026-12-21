#[tokio::main]
async fn main() -> omni_core::Result<()> {
    omni_server::run_cloud().await
}
