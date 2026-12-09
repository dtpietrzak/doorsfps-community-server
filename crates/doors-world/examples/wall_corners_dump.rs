//! Prints recomputed wall corners for each map path as JSON lines:
//! `{"map":..., "none":[[x,z],...], "open":[[x,z],...]}` (f64 bits as hex for exactness).
use doors_world::DoorsMap;
use doors_world::wall_corners::recompute_wall_corners;

fn bits(v: &[doors_world::Vec2]) -> String {
    let parts: Vec<String> = v.iter().map(|p| format!("[\"{:016x}\",\"{:016x}\"]", p.x.to_bits(), p.z.to_bits())).collect();
    format!("[{}]", parts.join(","))
}

fn main() {
    for path in std::env::args().skip(1) {
        let text = std::fs::read_to_string(&path).expect("read");
        let map = DoorsMap::from_json_str(&text).expect("parse");
        let all: Vec<String> = map.doors.iter().map(|d| d.id.clone()).collect();
        let none = recompute_wall_corners(&map, None);
        let open = recompute_wall_corners(&map, Some(&all));
        println!("{{\"map\":\"{}\",\"none\":{},\"open\":{}}}", path, bits(&none), bits(&open));
    }
}
