include!("../assets/version.rs");

fn main() {
    embed_resource::compile("app.rc", embed_resource::NONE).manifest_optional().unwrap();
    name_the_program("SearchMate Screenshot");
}
