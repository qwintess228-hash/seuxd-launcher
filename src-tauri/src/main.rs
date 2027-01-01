// Без этой строки в релизе рядом с окном открывалась бы консоль.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    seuuxd_launcher_lib::run()
}
