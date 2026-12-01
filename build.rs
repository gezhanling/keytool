use std::path::PathBuf;

#[cfg(windows)]
fn main() {
    // `assets/icon.png` 是整个项目唯一、统一的图标源：
    //   * 运行时托盘图标  —— 见 src/main.rs 的 make_icon()
    //   * 编译期嵌入 exe 的资源图标 —— 见下方，由同一张 png 生成
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").unwrap());

    // 读取 PNG，并直接从 PNG 字节组装成 ICO。
    // ICO 允许把 PNG 数据原样塞进图像数据区（Vista 起 Windows 原生支持），
    // 因此无需额外的尺寸解码/重编码，icon.png 的像素即最终像素。
    let png = std::fs::read("assets/icon.png").expect("无法读取 assets/icon.png");
    let (w, h) = parse_png_size(&png);
    let width_byte = if w >= 256 { 0u8 } else { w as u8 };
    let height_byte = if h >= 256 { 0u8 } else { h as u8 };

    let mut ico: Vec<u8> = Vec::new();
    // ICONDIR
    ico.extend_from_slice(&[0, 0]); // reserved
    ico.extend_from_slice(&[1, 0]); // type = 1 (icon)
    ico.extend_from_slice(&[1, 0]); // image count = 1
    // ICONDIRENTRY（16 字节）
    ico.push(width_byte);
    ico.push(height_byte);
    ico.push(0); // color count（>8bpp 时填 0）
    ico.push(0); // reserved
    ico.extend_from_slice(&[1, 0]); // color planes = 1
    ico.extend_from_slice(&[32, 0]); // bits per pixel = 32
    ico.extend_from_slice(&(png.len() as u32).to_le_bytes()); // bytes in resource
    ico.extend_from_slice(&((6 + 16) as u32).to_le_bytes()); // image offset
    // 图像数据 = 原始 PNG
    ico.extend_from_slice(&png);

    let ico_path = out_dir.join("app.ico");
    std::fs::write(&ico_path, &ico).expect("无法写入临时 app.ico");

    // 将图标嵌入 exe（同时附带默认 manifest）
    let mut res = winres::WindowsResource::new();
    res.set_icon(ico_path.to_str().unwrap());
    res.compile().expect("无法嵌入 exe 图标资源");

    // 图标源变更时重新构建
    println!("cargo:rerun-if-changed=assets/icon.png");
}

#[cfg(not(windows))]
fn main() {
    // 非 Windows 平台无需嵌入资源图标
    let _ = std::env::var("OUT_DIR");
}

/// 从 PNG 文件头（IHDR）读取宽高（大端）。
fn parse_png_size(png: &[u8]) -> (u32, u32) {
    // 至少 33 字节：8 字节签名 + 4 长度 + 4 类型 + 13 IHDR 数据
    assert!(png.len() >= 33 && &png[1..4] == b"PNG", "assets/icon.png 不是合法 PNG");
    let w = u32::from_be_bytes([png[16], png[17], png[18], png[19]]);
    let h = u32::from_be_bytes([png[20], png[21], png[22], png[23]]);
    (w, h)
}
