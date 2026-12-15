// Шаблоны страниц вшиваются в программу: сервер запускается одним файлом.
fn main() {
    minijinja_embed::embed_templates!("templates");
    println!("cargo:rerun-if-changed=templates");
    println!("cargo:rerun-if-changed=static");
    println!("cargo:rerun-if-changed=migrations");
}
