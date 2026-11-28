fn main() {
    embed_resource::compile("islet.rc", embed_resource::NONE)
        .manifest_optional()
        .expect("embed Islet app icon");
}
