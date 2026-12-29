include!("../assets/version.rs");

fn main() {
    let config = slint_build::CompilerConfiguration::new().with_style("fluent-dark".into());
    slint_build::compile_with_config("ui/main.slint", config).unwrap();
    embed_resource::compile("app.rc", embed_resource::NONE).manifest_optional().unwrap();
    name_the_program("SearchMate");
}
