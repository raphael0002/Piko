fn main() {
    embed_resource::compile("perch.rc", embed_resource::NONE)
        .manifest_optional()
        .expect("embed Perch app icon");
}
