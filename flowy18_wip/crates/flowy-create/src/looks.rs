//! 1.7.7 visual-style catalog. Home stores the prompt; empty means unset.

#[derive(Clone, Copy, Debug)]
pub struct LookPreset {
    pub key: &'static str,
    pub category: &'static str,
    pub label: &'static str,
    pub prompt: &'static str,
}

pub const LOOK_PRESETS: &[LookPreset] = &[
    LookPreset {
        key: "cinematic",
        category: "liveAction",
        label: "电影写实",
        prompt: "cinematic film look, believable designed characters, natural wardrobe and lighting, clean healthy facial skin with clear readable features",
    },
    LookPreset {
        key: "anamorphicBlockbuster",
        category: "liveAction",
        label: "宽银幕大片",
        prompt: "Hollywood blockbuster anamorphic cinema, 2.39 widescreen framing, teal-and-orange grade, motivated practicals with rim light, shallow depth of field, clean healthy facial skin with clear readable features",
    },
    LookPreset {
        key: "documentary",
        category: "liveAction",
        label: "纪录片",
        prompt: "documentary cinema look, natural ambient light, handheld intimacy, observational framing, clean healthy faces with clear features, authentic wardrobe and locations",
    },
    LookPreset {
        key: "vintageFilm",
        category: "liveAction",
        label: "复古胶片",
        prompt: "35mm vintage film look, Kodak Portra color science, soft halation, fine grain, warm highlights, cinematic framing, clean healthy facial skin with clear readable features",
    },
    LookPreset {
        key: "editorial",
        category: "liveAction",
        label: "时尚大片",
        prompt: "high-fashion editorial photography look, sculpted beauty lighting, rich fabric texture, magazine-cover composition, polished color grade, clean healthy facial skin with clear readable features",
    },
    LookPreset {
        key: "commercial",
        category: "liveAction",
        label: "商业广告",
        prompt: "premium commercial advertising look, clean keyed lighting, crisp product-grade detail, shallow depth of field, polished color grade, clean healthy facial skin with clear features",
    },
    LookPreset {
        key: "indieHandheld",
        category: "liveAction",
        label: "独立手持",
        prompt: "raw indie film aesthetic, handheld documentary camera, natural available light, low-contrast unpolished grade, intimate observational feel, clean healthy faces with clear features",
    },
    LookPreset {
        key: "kDrama",
        category: "liveAction",
        label: "韩剧质感",
        prompt: "Korean drama live-action cinema, luminous beauty lighting, clean Seoul interiors, soft contrast, polished contemporary wardrobe, intimate two-shot framing, clean healthy facial skin with clear readable features",
    },
    LookPreset {
        key: "hkCinema",
        category: "liveAction",
        label: "港片风",
        prompt: "Hong Kong genre cinema, neon-soaked night streets, kinetic practical lighting, slightly warm tungsten mixed with cool fluorescents, lived-in urban texture, clean healthy faces with clear features",
    },
    LookPreset {
        key: "idolMv",
        category: "liveAction",
        label: "偶像 MV",
        prompt: "idol music-video live-action look, high-key beauty lighting, glossy costume and set design, rhythmic camera, saturated but clean color grade, clean healthy facial skin with clear readable features",
    },
    LookPreset {
        key: "a24Muted",
        category: "liveAction",
        label: "文艺冷调",
        prompt: "prestige indie live-action cinema, muted earth palette, naturalistic available light, quiet negative space, restrained contrast, observational framing, clean healthy faces with clear features",
    },
    LookPreset {
        key: "imax70mm",
        category: "liveAction",
        label: "巨幕 IMAX",
        prompt: "large-format 70mm IMAX live-action cinema, immense vertical scale, ultra-fine grain, deep focus landscapes, immersive wide compositions, clean healthy facial skin with clear readable features",
    },
    LookPreset {
        key: "sixteenMm",
        category: "liveAction",
        label: "16mm 胶片",
        prompt: "16mm film live-action look, visible organic grain, slightly warm highlights, gentle halation, intimate documentary framing, tactile analog texture, clean healthy faces with clear features",
    },
    LookPreset {
        key: "foundFootage",
        category: "liveAction",
        label: "伪纪录",
        prompt: "found-footage live-action cinema, consumer-camera framing, available light, diegetic shake, raw observational grade, diegetic date-stamp atmosphere without overlay text, clean healthy faces with clear features",
    },
    LookPreset {
        key: "urbanRomance",
        category: "liveAction",
        label: "都市言情",
        prompt: "Chinese urban romance live-action drama, contemporary city interiors, soft beauty key light, glossy wardrobe, warm-cool mixed practicals, intimate two-shot blocking, clean healthy facial skin with clear readable features",
    },
    LookPreset {
        key: "republicanEra",
        category: "liveAction",
        label: "民国年代",
        prompt: "Republican-era Chinese period live-action cinema, cheongsam and tailored coats, amber tungsten practicals, rain-slick cobblestones, restrained 1930s production design, clean healthy faces with clear features",
    },
    LookPreset {
        key: "campusYouth",
        category: "liveAction",
        label: "校园青春",
        prompt: "campus youth live-action drama, sunlit school courtyards, school-uniform wardrobe, high-key daylight, light bloom, coming-of-age color, clean healthy facial skin with clear readable features",
    },
    LookPreset {
        key: "pastelTableau",
        category: "liveAction",
        label: "糖果对称",
        prompt: "centered-symmetry tableau live-action cinema, pastel production design, front-on locked camera, dollhouse color blocking, dry deadpan timing, meticulously dressed sets, clean healthy faces with clear features",
    },
    LookPreset {
        key: "noir",
        category: "genreMood",
        label: "黑色电影",
        prompt: "classic film noir, high-contrast black and white cinematography, dramatic chiaroscuro lighting, deep shadows, anamorphic bokeh, clean healthy faces with clear features",
    },
    LookPreset {
        key: "cyberpunk",
        category: "genreMood",
        label: "赛博朋克",
        prompt: "cyberpunk neo-noir night city, neon rim light, rain-slick streets, teal-and-magenta grade, volumetric haze, cinematic composition, clean healthy facial skin with clear readable features",
    },
    LookPreset {
        key: "westernEpic",
        category: "genreMood",
        label: "西部史诗",
        prompt: "western epic cinema, dusty golden-hour backlight, high contrast silhouettes, warm amber and deep orange grade, atmospheric haze, cinematic framing, clean healthy faces with clear features",
    },
    LookPreset {
        key: "romanticGolden",
        category: "genreMood",
        label: "浪漫金辉",
        prompt: "classical romantic cinema, soft pink-and-golden hour light, gentle bloom, intimate close framing, warm nostalgic grade, clean healthy facial skin with clear readable features",
    },
    LookPreset {
        key: "horrorGothic",
        category: "genreMood",
        label: "哥特恐怖",
        prompt: "gothic horror cinema, cold desaturated palette, practical candle and moonlight, deep negative fill, unsettling slow camera, cinematic tension, clean healthy faces with clear readable features",
    },
    LookPreset {
        key: "sciFiClean",
        category: "genreMood",
        label: "科幻冷调",
        prompt: "clean sci-fi cinema, cool cyan-silver grade, soft LED panels and practical screens, precise geometric sets, shallow depth of field, clean healthy facial skin with clear readable features",
    },
    LookPreset {
        key: "xianxia",
        category: "genreMood",
        label: "仙侠古装",
        prompt: "Chinese xianxia live-action cinema, flowing hanfu silk, misty mountain palaces, jade and gold accents, volumetric dawn light, period-accurate wardrobe, clean healthy facial skin with clear readable features",
    },
    LookPreset {
        key: "steampunk",
        category: "genreMood",
        label: "蒸汽朋克",
        prompt: "steampunk live-action cinema, brass gears and riveted metal, warm gaslamp practicals, sepia-amber grade, Victorian-industrial wardrobe, cinematic framing, clean healthy faces with clear features",
    },
    LookPreset {
        key: "vaporwave",
        category: "genreMood",
        label: "蒸汽波",
        prompt: "vaporwave live-action look, pastel magenta-and-cyan grade, chrome and marble sets, retro-futurist 80s lighting, dreamy bloom, clean healthy facial skin with clear readable features",
    },
    LookPreset {
        key: "wuxia",
        category: "genreMood",
        label: "武侠江湖",
        prompt: "Chinese wuxia live-action cinema, bamboo forests and inn courtyards, martial-arts silk wardrobe, dust motes in shaft light, earthy period grade, kinetic but photoreal fighting, clean healthy faces with clear features",
    },
    LookPreset {
        key: "darkFantasy",
        category: "genreMood",
        label: "暗黑奇幻",
        prompt: "dark-fantasy live-action cinema, torchlit stone halls, wet iron and worn leather, low-key chiaroscuro, desaturated moss-and-ember palette, mythic production design, clean healthy faces with clear readable features",
    },
    LookPreset {
        key: "postApocalyptic",
        category: "genreMood",
        label: "废土末世",
        prompt: "post-apocalyptic live-action cinema, bleached daylight, rust and dust textures, scavenged wardrobe, long empty landscapes, muted ochre grade, clean healthy faces with clear features",
    },
    LookPreset {
        key: "thrillerTeal",
        category: "genreMood",
        label: "悬疑冷青",
        prompt: "contemporary thriller live-action cinema, teal-and-amber night grade, hard practicals, rain-wet streets, tense negative fill, precise blocking, clean healthy facial skin with clear readable features",
    },
    LookPreset {
        key: "warEpic",
        category: "genreMood",
        label: "战争史诗",
        prompt: "war-epic live-action cinema, muddy earth and smoke, overcast natural light, large-scale troop staging, desaturated khaki grade, tactile uniforms and gear, clean healthy faces with clear features",
    },
    LookPreset {
        key: "manhua3d",
        category: "animation",
        label: "3D 漫剧",
        prompt: "3D CG animation style, game-engine quality render, semi-realistic stylized characters, refined facial features, detailed materials and textures, cinematic lighting, high detail — NOT photoreal live-action, NOT flat 2D cel",
    },
    LookPreset {
        key: "toonShader3d",
        category: "animation",
        label: "三渲二",
        prompt: "toon-shaded 3D animation, 2D anime lighting on 3D models, hard cel shadow bands, clean contour lines over sculpted forms — NOT photoreal live-action, NOT flat paper cutout",
    },
    LookPreset {
        key: "anime",
        category: "animation",
        label: "日式动画",
        prompt: "theatrical anime / animated-film character design, clear volume and soft painted shading, detailed hair strands and fabric folds, rich wardrobe materials, storybook colors — NOT flat paper-doll cel cutout, NOT photoreal live-action",
    },
    LookPreset {
        key: "animeCel",
        category: "animation",
        label: "日漫赛璐璐",
        prompt: "Japanese anime style, cel shading, clean crisp line art, vivid saturated colors, expressive character designs, detailed painted backgrounds — NOT photoreal live-action",
    },
    LookPreset {
        key: "ghibli",
        category: "animation",
        label: "水彩手绘动画",
        prompt: "hand-drawn animation, soft watercolor backgrounds, warm natural light, gentle character acting, painterly sky and foliage, cinematic anime composition — NOT photoreal live-action",
    },
    LookPreset {
        key: "shinkai",
        category: "animation",
        label: "晴空细绘动画",
        prompt: "cinematic anime, hyper-detailed painted skies, luminous god-rays, crisp urban and landscape backgrounds, emotional close-ups, cinematic anime composition — NOT photoreal live-action",
    },
    LookPreset {
        key: "donghua",
        category: "animation",
        label: "国风动效",
        prompt: "Chinese donghua / animated-film look, refined linework with soft cel shading, flowing fabric and hair detail, ink-inspired accents, cinematic anime staging — NOT flat paper-doll cutout, NOT photoreal live-action",
    },
    LookPreset {
        key: "pixar3d",
        category: "animation",
        label: "3D 动画电影",
        prompt: "feature 3D CG animation film, appealing character design, subsurface skin, detailed cloth and hair, cinematic lighting and camera language, warm family-film color — NOT photoreal live-action",
    },
    LookPreset {
        key: "claymation",
        category: "animation",
        label: "黏土定格",
        prompt: "soft 3D claymation / stop-motion look, rounded plasticine forms, matte clay texture with subtle fingerprint detail, tactile miniature sets, studio soft light — NOT photoreal live-action",
    },
    LookPreset {
        key: "stopMotion",
        category: "animation",
        label: "定格偶戏",
        prompt: "premium stop-motion puppet animation, handcrafted fabric and felt textures, miniature practical sets, slight frame-step motion feel, warm tactile lighting — NOT photoreal live-action, NOT flat 2D cartoon",
    },
    LookPreset {
        key: "americanCartoon",
        category: "animation",
        label: "美式卡通",
        prompt: "American cartoon animation, bold graphic shapes, squash-and-stretch appeal, flat vibrant color, clean outlines, Saturday-morning energy — NOT photoreal live-action, NOT Japanese anime",
    },
    LookPreset {
        key: "lowPoly",
        category: "animation",
        label: "低多边形",
        prompt: "low-poly 3D animation, faceted geometric forms, limited color palette, clean ambient occlusion, stylized game-art lighting — NOT photoreal live-action, NOT smooth subdivision-surface CGI",
    },
    LookPreset {
        key: "unrealCinematic",
        category: "animation",
        label: "UE 电影级",
        prompt: "Unreal Engine cinematic 3D animation, real-time path-traced lighting, stylized game characters with film cameras, high-fidelity materials — NOT photoreal live-action photography, NOT flat 2D cel",
    },
    LookPreset {
        key: "disney2d",
        category: "animation",
        label: "古典二维手绘",
        prompt: "classical 2D animation, clean construction, squash-and-stretch appeal, painted backgrounds, theatrical staging, hand-drawn character acting — NOT photoreal live-action, NOT Japanese anime",
    },
    LookPreset {
        key: "chibi",
        category: "animation",
        label: "Q 版萌系",
        prompt: "chibi animation, super-deformed cute proportions, oversized heads, simple rounded limbs, pastel candy color, playful staging — NOT photoreal live-action, NOT realistic anatomy",
    },
    LookPreset {
        key: "mechaAnime",
        category: "animation",
        label: "机甲动画",
        prompt: "mecha anime, mechanical hard-surface robots, panel-line cel shading, dramatic sky backgrounds, theatrical anime composition — NOT photoreal live-action, NOT soft toy 3D",
    },
    LookPreset {
        key: "legoBrickfilm",
        category: "animation",
        label: "积木定格",
        prompt: "plastic brickfilm stop-motion animation, visible plastic studs and clutch, miniature brick-built sets, clicky frame-step motion, studio product light — NOT photoreal live-action, NOT smooth CGI",
    },
    LookPreset {
        key: "feltWool",
        category: "animation",
        label: "毛毡偶戏",
        prompt: "needle-felted wool stop-motion animation, fuzzy felted characters, visible fiber texture, handmade miniature sets, warm tactile lighting — NOT photoreal live-action, NOT smooth 3D plastic",
    },
    LookPreset {
        key: "crayonKids",
        category: "animation",
        label: "蜡笔童书",
        prompt: "children crayon illustration animation, waxy crayon strokes, construction-paper grain, naive charming drawing, storybook staging — NOT photoreal live-action, NOT slick digital paint",
    },
    LookPreset {
        key: "illustration",
        category: "illustration",
        label: "绘本插画",
        prompt: "painted illustration style, detailed brushwork, storybook atmosphere, cinematic composition (not anime), expressive designed characters",
    },
    LookPreset {
        key: "watercolor",
        category: "illustration",
        label: "水彩手绘",
        prompt: "soft watercolor hand-drawn illustration, translucent washes, paper texture, gentle edges, storybook palette, cinematic framing — NOT photoreal live-action",
    },
    LookPreset {
        key: "inkWash",
        category: "illustration",
        label: "水墨写意",
        prompt: "Chinese ink-wash painting animation, expressive brush strokes, misty negative space, restrained ink palette with soft wet edges, poetic cinematic framing — NOT photoreal live-action",
    },
    LookPreset {
        key: "oilPaint",
        category: "illustration",
        label: "油画质感",
        prompt: "classical oil painting look, visible impasto brushwork, rich glazed color, Rembrandt-inspired lighting, cinematic portrait composition — NOT photoreal live-action photography",
    },
    LookPreset {
        key: "comic",
        category: "illustration",
        label: "欧美漫画",
        prompt: "graphic novel / comic book style, bold ink linework, dramatic panel lighting, rich flat-to-cel color, cinematic comic composition — NOT photoreal live-action",
    },
    LookPreset {
        key: "webtoon",
        category: "illustration",
        label: "韩漫竖屏",
        prompt: "Korean webtoon / manhwa illustration style, clean digital linework, soft gradient cel shading, expressive eyes, vertical-scroll friendly framing, polished comic color — NOT photoreal live-action",
    },
    LookPreset {
        key: "ukiyoE",
        category: "illustration",
        label: "浮世绘",
        prompt: "ukiyo-e woodblock illustration, flat layered color, visible grain and baren texture, bold contour lines, Edo print composition, hand-printed atmosphere — NOT photoreal live-action",
    },
    LookPreset {
        key: "paperCut",
        category: "illustration",
        label: "剪纸定格",
        prompt: "paper-cut stop-motion animation, layered colored paper silhouettes, visible cut edges and slight shadow gaps, folk-craft lighting, tactile miniature sets — NOT photoreal live-action",
    },
    LookPreset {
        key: "charcoal",
        category: "illustration",
        label: "炭笔素描",
        prompt: "charcoal drawing illustration, dusty compressed-charcoal strokes, paper tooth, dramatic tonal modeling, sketchbook cinematic framing — NOT photoreal live-action photography",
    },
    LookPreset {
        key: "lineArt",
        category: "illustration",
        label: "线稿平涂",
        prompt: "clean line-art illustration, uniform ink contours, flat limited color fills, graphic poster composition, crisp digital inking — NOT photoreal live-action, NOT painterly oil",
    },
    LookPreset {
        key: "dunhuang",
        category: "illustration",
        label: "敦煌壁画",
        prompt: "Dunhuang mural painting illustration, mineral pigment fresco, flying apsaras linework, aged plaster texture, Buddhist cave-art palette, painted not photographed — NOT photoreal live-action",
    },
    LookPreset {
        key: "stainedGlass",
        category: "illustration",
        label: "彩绘玻璃",
        prompt: "stained-glass illustration, leaded black cames, jewel-tone translucent panes, cathedral backlight, mosaic narrative panels — NOT photoreal live-action photography",
    },
    LookPreset {
        key: "artNouveau",
        category: "illustration",
        label: "新艺术",
        prompt: "Art Nouveau illustration, whiplash botanical line, decorative posters, gold and muted jewel tones, Mucha-like ornamental frames without lettering — NOT photoreal live-action",
    },
    LookPreset {
        key: "popArt",
        category: "illustration",
        label: "波普印刷",
        prompt: "Pop art print illustration, Ben-Day dots, hard complementary flats, comic-advertising graphics, silkscreen texture — NOT photoreal live-action photography",
    },
    LookPreset {
        key: "shadowPuppet",
        category: "illustration",
        label: "皮影戏",
        prompt: "Chinese shadow puppet animation, translucent leather silhouettes, articulated joints, backlit parchment screen, warm oil-lamp glow — NOT photoreal live-action",
    },
    LookPreset {
        key: "pastelGouache",
        category: "illustration",
        label: "水粉平涂",
        prompt: "gouache illustration, opaque matte pigment, soft-edged color blocking, Morandi muted palette, hand-painted poster atmosphere — NOT photoreal live-action",
    },
    LookPreset {
        key: "shoujoManga",
        category: "illustration",
        label: "少女漫画",
        prompt: "shoujo manga illustration, glitter eyes, floral screentones, delicate linework, romantic panel lighting, shojo comic composition — NOT photoreal live-action",
    },
    LookPreset {
        key: "lianhuanhua",
        category: "illustration",
        label: "连环画",
        prompt: "Chinese lianhuanhua illustration, compact inked panels, economical line, period storybook staging, printed-paper graphic novel look — NOT photoreal live-action",
    },
    LookPreset {
        key: "pixelArt",
        category: "crafted",
        label: "像素复古",
        prompt: "premium pixel-art animation, deliberate low-resolution mosaic, limited retro palette, crisp pixel clusters, cinematic staging within pixel medium — NOT photoreal live-action, NOT smooth 3D",
    },
    LookPreset {
        key: "blindBox3d",
        category: "crafted",
        label: "盲盒潮玩",
        prompt: "collectible blind-box / designer toy 3D look, chibi proportions, soft matte vinyl material, cute stylized faces, clean studio product lighting — NOT photoreal live-action",
    },
    LookPreset {
        key: "dreamlike",
        category: "crafted",
        label: "梦幻超现实",
        prompt: "dreamlike surreal cinema, soft ethereal bloom, floating particles, impossible gentle physics, pastel-mist color grade, poetic composition, clean healthy faces with clear readable features",
    },
    LookPreset {
        key: "vhsRetro",
        category: "crafted",
        label: "VHS 录像带",
        prompt: "vintage VHS home-video look, soft tracking noise, slight chromatic aberration, muted 90s color cast, CRT softness, nostalgic handheld framing, clean healthy faces with clear features",
    },
    LookPreset {
        key: "isometric",
        category: "crafted",
        label: "等距微缩",
        prompt: "clean isometric 3D miniature diorama, 2:1 axonometric view, soft ambient occlusion, toy-scale sets and characters, even studio light — NOT photoreal perspective, NOT flat paper cutout",
    },
    LookPreset {
        key: "voxel",
        category: "crafted",
        label: "体素方块",
        prompt: "voxel 3D animation, cubic blocky forms, limited Minecraft-like palette, chunky ambient occlusion, toy-scale cubic worlds — NOT photoreal live-action, NOT smooth subdivision surfaces",
    },
    LookPreset {
        key: "origami",
        category: "crafted",
        label: "折纸定格",
        prompt: "origami stop-motion animation, folded paper sculpture characters, visible crease geometry, hard paper edges, clean tabletop lighting — NOT photoreal live-action, NOT cut-paper silhouettes",
    },
    LookPreset {
        key: "glitchArt",
        category: "crafted",
        label: "故障艺术",
        prompt: "glitch art video, datamosh pixel smear, RGB channel split, codec-block artifacts, digital decay aesthetic — NOT photoreal clean cinema, NOT analog film grain",
    },
    LookPreset {
        key: "polaroid",
        category: "crafted",
        label: "拍立得",
        prompt: "instant Polaroid live-action look, square faded frame, chemical color shift, soft flash, nostalgic snapshot staging, clean healthy faces with clear features",
    },
    LookPreset {
        key: "super8",
        category: "crafted",
        label: "Super 8",
        prompt: "Super 8 home-movie live-action look, warm gate weave, light leaks, saturated vintage stock, handheld family framing, clean healthy faces with clear features",
    },
    LookPreset {
        key: "court-pageant",
        category: "liveAction",
        label: "宫廷盛典",
        prompt: "court pageant live-action look, ceremonial costume, candlelit halls, formal blocking, rich textile detail, clean healthy faces with clear features",
    },
    LookPreset {
        key: "nature-healing",
        category: "liveAction",
        label: "自然治愈",
        prompt: "nature-healing live-action look, soft daylight, quiet landscapes, gentle pacing, organic color, clean healthy faces with clear features",
    },
    LookPreset {
        key: "space-opera",
        category: "genreMood",
        label: "太空歌剧",
        prompt: "space opera cinematic look, vast starfields, designed spacecraft, dramatic rim light, operatic scale, clean healthy faces with clear features",
    },
];

#[must_use]
pub fn look_label(style: &str) -> Option<&'static str> {
    let trimmed = style.trim();
    if trimmed.is_empty() {
        return None;
    }
    LOOK_PRESETS
        .iter()
        .find(|preset| preset.key == trimmed || preset.prompt == trimmed)
        .map(|preset| preset.label)
}

#[must_use]
pub fn look_prompt(style: &str) -> String {
    let trimmed = style.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    LOOK_PRESETS
        .iter()
        .find(|preset| preset.key == trimmed)
        .map_or_else(|| trimmed.to_string(), |preset| preset.prompt.to_string())
}
