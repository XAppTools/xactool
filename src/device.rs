//! Offline device traits. Sources and snapshot selection are documented
//! in docs/ios-resource-compilers.md. The graphics ceiling follows the
//! CoreUI feature classes supported by Entry::rendition_traits.
#[derive(Clone, Copy)]
pub struct Profile {
    pub scale: u16,
    pub p3: bool,
    pub memory: u16,
    pub graphics: u16,
}
impl Profile {
    pub fn lookup(model: &str) -> Option<Self> {
        let (scale, p3, memory, graphics) = match model {
            "ipad2,1" | "ipad2,2" | "ipad2,3" | "ipad2,4" | "ipad2,5" | "ipad2,6" | "ipad2,7" => {
                (1, false, 0, 0)
            }
            "iphone4,1" => (2, false, 0, 0),
            "ipad3,1" | "ipad3,2" | "ipad3,3" | "ipad3,4" | "ipad3,5" | "ipad3,6" | "iphone5,1"
            | "iphone5,2" | "iphone5,3" | "iphone5,4" => (2, false, 1, 0),
            "ipad4,1" | "ipad4,2" | "ipad4,3" | "ipad4,4" | "ipad4,5" | "ipad4,6" | "ipad4,7"
            | "ipad4,8" | "ipad4,9" | "iphone6,1" | "iphone6,2" => (2, false, 1, 1),
            "iphone7,2" => (2, false, 1, 2),
            "ipad5,1" | "ipad5,2" | "ipad5,3" | "ipad5,4" => (2, false, 2, 2),
            "ipad6,11" | "ipad6,12" | "ipad7,5" | "ipad7,6" | "iphone8,1" | "iphone8,4" => {
                (2, false, 2, 4)
            }
            "ipad6,7" | "ipad6,8" => (2, false, 3, 4),
            "ipad13,18" | "ipad13,19" => (2, false, 3, 6),
            "ipad7,11" | "ipad7,12" => (2, false, 4, 4),
            "ipad11,6" | "ipad11,7" | "ipad12,1" | "ipad12,2" => (2, false, 4, 6),
            "ipad15,7" | "ipad15,8" => (2, false, 6, 6),
            "ipad16,10" | "ipad16,11" | "ipad16,9" | "ipad17,1-a" | "ipad17,2-a" | "ipad17,3-a"
            | "ipad17,4-a" | "ipad19,2" => (2, true, 12, 6),
            "ipad13,11" | "ipad13,5" | "ipad13,7" | "ipad13,9" | "ipad14,3-b" | "ipad14,4"
            | "ipad14,4-b" | "ipad14,5" | "ipad14,5-b" | "ipad14,6-b" | "ipad16,3-b"
            | "ipad16,4" | "ipad16,4-b" | "ipad16,5-b" | "ipad16,6" | "ipad16,6-b"
            | "ipad17,1-b" | "ipad17,2" | "ipad17,2-b" | "ipad17,3-b" | "ipad17,4"
            | "ipad17,4-b" => (2, true, 16, 6),
            "ipad6,3" | "ipad6,4" | "iphone9,1" | "iphone9,3" => (2, true, 2, 4),
            "iphone10,1" | "iphone10,4" => (2, true, 2, 5),
            "ipad7,1" | "ipad7,2" | "ipad7,3" | "ipad7,4" => (2, true, 3, 4),
            "ipad13,1" | "ipad13,2" | "ipad14,1" | "ipad14,2" | "ipad8,1" | "ipad8,3"
            | "ipad8,5" | "ipad8,7" | "iphone12,1" | "iphone14,6" => (2, true, 3, 6),
            "ipad11,1" | "ipad11,2" | "ipad11,3" | "ipad11,4" | "iphone11,8" | "iphone12,8" => {
                (2, true, 4, 6)
            }
            "ipad8,10" | "ipad8,11" | "ipad8,12" | "ipad8,2" | "ipad8,4" | "ipad8,6"
            | "ipad8,8" | "ipad8,9" => (2, true, 6, 6),
            "ipad13,10" | "ipad13,16" | "ipad13,17" | "ipad13,4" | "ipad13,6" | "ipad13,8"
            | "ipad14,10" | "ipad14,11" | "ipad14,3" | "ipad14,3-a" | "ipad14,4-a"
            | "ipad14,5-a" | "ipad14,6-a" | "ipad14,8" | "ipad14,9" | "ipad15,3" | "ipad15,4"
            | "ipad15,5" | "ipad15,6" | "ipad16,1" | "ipad16,2" | "ipad16,3-a" | "ipad16,4-a"
            | "ipad16,5-a" | "ipad16,6-a" => (2, true, 8, 6),
            "iphone7,1" => (3, false, 1, 2),
            "iphone8,2" => (3, false, 2, 4),
            "iphone18,1" | "iphone18,2" | "iphone18,4" | "iphone19,2" | "iphone19,3"
            | "iphone19,4" | "iphone19,7" => (3, true, 12, 6),
            "iphone11,2" | "iphone11,4" | "iphone11,6" | "iphone12,3" | "iphone12,5"
            | "iphone13,1" | "iphone13,2" | "iphone14,4" | "iphone14,5" => (3, true, 3, 6),
            "iphone9,2" | "iphone9,4" => (3, true, 4, 4),
            "iphone10,2" | "iphone10,3" | "iphone10,5" | "iphone10,6" => (3, true, 4, 5),
            "iphone13,3" | "iphone13,4" | "iphone14,2" | "iphone14,3" | "iphone14,7"
            | "iphone14,8" | "iphone15,2" | "iphone15,3" | "iphone15,4" | "iphone15,5" => {
                (3, true, 6, 6)
            }
            "iphone16,1" | "iphone16,2" | "iphone17,1" | "iphone17,2" | "iphone17,3"
            | "iphone17,4" | "iphone17,5" | "iphone18,3" | "iphone18,5" => (3, true, 8, 6),
            _ => return None,
        };
        Some(Self {
            scale,
            p3,
            memory,
            graphics,
        })
    }
}
