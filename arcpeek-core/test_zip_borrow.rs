use std::fs::File;
use std::io::{Read, Seek};
use zip::ZipArchive;

fn main() {
    let mut archive = ZipArchive::new(File::open("test.zip").unwrap()).unwrap();
    let mut current_file = archive.by_index(0).unwrap();
    current_file.read_exact(&mut [0; 10]).unwrap();
}
