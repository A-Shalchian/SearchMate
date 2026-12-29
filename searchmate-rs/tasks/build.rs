include!("../assets/version.rs");

fn main() {
    embed_resource::compile("app.rc", embed_resource::NONE).manifest_required().unwrap();
    name_the_program("SearchMate Tasks");
}
