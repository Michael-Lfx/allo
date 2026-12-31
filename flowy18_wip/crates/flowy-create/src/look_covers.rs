//! Embedded 1.7.7 look cover images.

#[must_use]
pub fn look_cover_bytes(key: &str) -> Option<&'static [u8]> {
    match key {
        "a24Muted" => Some(include_bytes!("../assets/looks/a24Muted.webp")),
        "americanCartoon" => {
            Some(include_bytes!("../assets/looks/americanCartoon.webp"))
        }
        "anamorphicBlockbuster" => {
            Some(include_bytes!("../assets/looks/anamorphicBlockbuster.webp"))
        }
        "anime" => Some(include_bytes!("../assets/looks/anime.webp")),
        "animeCel" => Some(include_bytes!("../assets/looks/animeCel.webp")),
        "artNouveau" => Some(include_bytes!("../assets/looks/artNouveau.webp")),
        "blindBox3d" => Some(include_bytes!("../assets/looks/blindBox3d.webp")),
        "campusYouth" => {
            Some(include_bytes!("../assets/looks/campusYouth.webp"))
        }
        "charcoal" => Some(include_bytes!("../assets/looks/charcoal.webp")),
        "chibi" => Some(include_bytes!("../assets/looks/chibi.webp")),
        "cinematic" => Some(include_bytes!("../assets/looks/cinematic.webp")),
        "claymation" => Some(include_bytes!("../assets/looks/claymation.webp")),
        "comic" => Some(include_bytes!("../assets/looks/comic.webp")),
        "commercial" => Some(include_bytes!("../assets/looks/commercial.webp")),
        "court-pageant" => {
            Some(include_bytes!("../assets/looks/court-pageant.webp"))
        }
        "crayonKids" => Some(include_bytes!("../assets/looks/crayonKids.webp")),
        "cyberpunk" => Some(include_bytes!("../assets/looks/cyberpunk.webp")),
        "darkFantasy" => {
            Some(include_bytes!("../assets/looks/darkFantasy.webp"))
        }
        "disney2d" => Some(include_bytes!("../assets/looks/disney2d.webp")),
        "documentary" => {
            Some(include_bytes!("../assets/looks/documentary.webp"))
        }
        "donghua" => Some(include_bytes!("../assets/looks/donghua.webp")),
        "dreamlike" => Some(include_bytes!("../assets/looks/dreamlike.webp")),
        "dunhuang" => Some(include_bytes!("../assets/looks/dunhuang.webp")),
        "editorial" => Some(include_bytes!("../assets/looks/editorial.webp")),
        "feltWool" => Some(include_bytes!("../assets/looks/feltWool.webp")),
        "foundFootage" => {
            Some(include_bytes!("../assets/looks/foundFootage.webp"))
        }
        "ghibli" => Some(include_bytes!("../assets/looks/ghibli.webp")),
        "glitchArt" => Some(include_bytes!("../assets/looks/glitchArt.webp")),
        "hkCinema" => Some(include_bytes!("../assets/looks/hkCinema.webp")),
        "horrorGothic" => {
            Some(include_bytes!("../assets/looks/horrorGothic.webp"))
        }
        "idolMv" => Some(include_bytes!("../assets/looks/idolMv.webp")),
        "illustration" => {
            Some(include_bytes!("../assets/looks/illustration.webp"))
        }
        "imax70mm" => Some(include_bytes!("../assets/looks/imax70mm.webp")),
        "indieHandheld" => {
            Some(include_bytes!("../assets/looks/indieHandheld.webp"))
        }
        "inkWash" => Some(include_bytes!("../assets/looks/inkWash.webp")),
        "isometric" => Some(include_bytes!("../assets/looks/isometric.webp")),
        "kDrama" => Some(include_bytes!("../assets/looks/kDrama.webp")),
        "legoBrickfilm" => {
            Some(include_bytes!("../assets/looks/legoBrickfilm.webp"))
        }
        "lianhuanhua" => {
            Some(include_bytes!("../assets/looks/lianhuanhua.webp"))
        }
        "lineArt" => Some(include_bytes!("../assets/looks/lineArt.webp")),
        "lowPoly" => Some(include_bytes!("../assets/looks/lowPoly.webp")),
        "manhua3d" => Some(include_bytes!("../assets/looks/manhua3d.webp")),
        "mechaAnime" => Some(include_bytes!("../assets/looks/mechaAnime.webp")),
        "nature-healing" => {
            Some(include_bytes!("../assets/looks/nature-healing.webp"))
        }
        "noir" => Some(include_bytes!("../assets/looks/noir.webp")),
        "oilPaint" => Some(include_bytes!("../assets/looks/oilPaint.webp")),
        "origami" => Some(include_bytes!("../assets/looks/origami.webp")),
        "paperCut" => Some(include_bytes!("../assets/looks/paperCut.webp")),
        "pastelGouache" => {
            Some(include_bytes!("../assets/looks/pastelGouache.webp"))
        }
        "pastelTableau" => {
            Some(include_bytes!("../assets/looks/pastelTableau.webp"))
        }
        "pixar3d" => Some(include_bytes!("../assets/looks/pixar3d.webp")),
        "pixelArt" => Some(include_bytes!("../assets/looks/pixelArt.webp")),
        "polaroid" => Some(include_bytes!("../assets/looks/polaroid.webp")),
        "popArt" => Some(include_bytes!("../assets/looks/popArt.webp")),
        "postApocalyptic" => {
            Some(include_bytes!("../assets/looks/postApocalyptic.webp"))
        }
        "republicanEra" => {
            Some(include_bytes!("../assets/looks/republicanEra.webp"))
        }
        "romanticGolden" => {
            Some(include_bytes!("../assets/looks/romanticGolden.webp"))
        }
        "sciFiClean" => Some(include_bytes!("../assets/looks/sciFiClean.webp")),
        "shadowPuppet" => {
            Some(include_bytes!("../assets/looks/shadowPuppet.webp"))
        }
        "shinkai" => Some(include_bytes!("../assets/looks/shinkai.webp")),
        "shoujoManga" => {
            Some(include_bytes!("../assets/looks/shoujoManga.webp"))
        }
        "sixteenMm" => Some(include_bytes!("../assets/looks/sixteenMm.webp")),
        "space-opera" => {
            Some(include_bytes!("../assets/looks/space-opera.webp"))
        }
        "stainedGlass" => {
            Some(include_bytes!("../assets/looks/stainedGlass.webp"))
        }
        "steampunk" => Some(include_bytes!("../assets/looks/steampunk.webp")),
        "stopMotion" => Some(include_bytes!("../assets/looks/stopMotion.webp")),
        "super8" => Some(include_bytes!("../assets/looks/super8.webp")),
        "thrillerTeal" => {
            Some(include_bytes!("../assets/looks/thrillerTeal.webp"))
        }
        "toonShader3d" => {
            Some(include_bytes!("../assets/looks/toonShader3d.webp"))
        }
        "ukiyoE" => Some(include_bytes!("../assets/looks/ukiyoE.webp")),
        "unrealCinematic" => {
            Some(include_bytes!("../assets/looks/unrealCinematic.webp"))
        }
        "urbanRomance" => {
            Some(include_bytes!("../assets/looks/urbanRomance.webp"))
        }
        "vaporwave" => Some(include_bytes!("../assets/looks/vaporwave.webp")),
        "vhsRetro" => Some(include_bytes!("../assets/looks/vhsRetro.webp")),
        "vintageFilm" => {
            Some(include_bytes!("../assets/looks/vintageFilm.webp"))
        }
        "voxel" => Some(include_bytes!("../assets/looks/voxel.webp")),
        "warEpic" => Some(include_bytes!("../assets/looks/warEpic.webp")),
        "watercolor" => Some(include_bytes!("../assets/looks/watercolor.webp")),
        "webtoon" => Some(include_bytes!("../assets/looks/webtoon.webp")),
        "westernEpic" => {
            Some(include_bytes!("../assets/looks/westernEpic.webp"))
        }
        "wuxia" => Some(include_bytes!("../assets/looks/wuxia.webp")),
        "xianxia" => Some(include_bytes!("../assets/looks/xianxia.webp")),
        _ => None,
    }
}
