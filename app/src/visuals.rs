use super::*;
pub const fn rgb(n: u32) -> Color32 {
    Color32::from_rgb((n >> 16) as u8, (n >> 8) as u8, n as u8)
}
pub const BLUE: Color32 = rgb(0x275ff2);
pub const RED: Color32 = rgb(0xb72d48);
pub const GREEN: Color32 = rgb(0x10b387);
pub const PURPLE: Color32 = rgb(0x9161f6);
pub const WHITE: Color32 = Color32::WHITE;
#[derive(Clone, Copy)]
pub struct Theme {
    pub bg: Color32,
    pub panel_bg: Color32,
    pub text: Color32,
    pub body: Color32,
    pub muted: Color32,
    pub line: Color32,
    pub primary: Color32,
    pub soft: Color32,
    pub hover: Color32,
    pub green: Color32,
    pub dark: bool,
}
impl Theme {
    pub fn danger(self) -> Color32 {
        if self.dark { rgb(0xff9aa9) } else { RED }
    }
    pub fn new(dark: bool) -> Self {
        let col = |l, d| rgb(if dark { d } else { l });
        Self {
            dark,
            bg: col(0xf6f8fc, 0x0e1422),
            panel_bg: col(0xffffff, 0x171f31),
            text: col(0x14213d, 0xf2f6ff),
            body: col(0x34425d, 0xd4def0),
            muted: col(0x587093, 0xa1b0c9),
            line: col(0xe4e9f2, 0x2c374d),
            primary: col(0x245cea, 0x85adff),
            soft: col(0xecf2ff, 0x1d3563),
            hover: col(0xf4f7fc, 0x212d44),
            green: col(0x007559, 0x5fe0b0),
        }
    }
    pub fn panel(self) -> Frame {
        Frame::new()
            .fill(self.panel_bg)
            .stroke((1., self.line))
            .inner_margin(21)
            .corner_radius(17)
    }
    pub fn card(self, ui: &Ui, r: Rect) {
        ui.painter()
            .rect(r, 16, self.panel_bg, (1., self.line), StrokeKind::Inside);
    }
}
pub fn font(size: f32, bold: bool) -> FontId {
    FontId::new(
        size,
        if bold {
            FontFamily::Name("Inter SemiBold".into())
        } else {
            FontFamily::Proportional
        },
    )
}
pub fn init(ctx: &Context, dark: bool) {
    egui_extras::install_image_loaders(ctx);
    let mut fonts = FontDefinitions::default();
    for (name, data, family) in [
        (
            "inter450",
            include_bytes!("../../assets/Inter450.ttf").as_slice(),
            FontFamily::Proportional,
        ),
        (
            "inter650",
            include_bytes!("../../assets/Inter650.ttf").as_slice(),
            FontFamily::Name("Inter SemiBold".into()),
        ),
    ] {
        fonts
            .font_data
            .insert(name.into(), FontData::from_static(data).into());
        let mut fallback = fonts.families[&FontFamily::Proportional].clone();
        fallback.insert(0, name.into());
        fonts.families.insert(family, fallback);
    }
    ctx.set_fonts(fonts);
    style(ctx, dark)
}
pub fn style(ctx: &Context, dark: bool) {
    let t = Theme::new(dark);
    let mut v = if dark {
        Visuals::dark()
    } else {
        Visuals::light()
    };
    v.panel_fill = t.panel_bg;
    v.window_fill = t.panel_bg;
    v.extreme_bg_color = t.panel_bg;
    v.faint_bg_color = t.hover;
    v.override_text_color = Some(t.body);
    v.hyperlink_color = t.primary;
    v.selection.bg_fill = t.primary.gamma_multiply(0.35);
    v.widgets.inactive.weak_bg_fill = t.panel_bg;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, t.line);
    v.widgets.hovered.weak_bg_fill = t.soft;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, t.primary);
    for w in [
        &mut v.widgets.inactive,
        &mut v.widgets.active,
        &mut v.widgets.hovered,
        &mut v.widgets.noninteractive,
    ] {
        w.corner_radius = CornerRadius::same(8);
    }
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, t.line);
    ctx.set_visuals(v);
    ctx.style_mut(|st| {
        st.spacing.item_spacing = vec2(9., 10.);
        st.spacing.interact_size.y = 34.;
        st.spacing.button_padding = vec2(11., 6.);
        st.text_styles.insert(TextStyle::Body, font(14., false));
        st.text_styles.insert(TextStyle::Button, font(13., true));
        st.text_styles.insert(TextStyle::Heading, font(19., true));
        st.text_styles.insert(TextStyle::Small, font(12., false));
    });
}
pub fn heading(ui: &mut Ui, title: &str) {
    ui.label(
        RichText::new(title)
            .font(font(18., true))
            .color(Theme::new(ui.visuals().dark_mode).text),
    );
}
pub fn btn(ui: &mut Ui, label: &str) -> bool {
    ui.button(label)
        .on_hover_cursor(CursorIcon::PointingHand)
        .clicked()
}
pub fn primary(ui: &mut Ui, label: &str) -> bool {
    colored(ui, label, BLUE)
}
pub fn colored(ui: &mut Ui, label: &str, color: Color32) -> bool {
    ui.add(
        Button::new(RichText::new(label).color(WHITE))
            .fill(color)
            .stroke(Stroke::NONE),
    )
    .on_hover_cursor(CursorIcon::PointingHand)
    .clicked()
}
pub fn rect(p: Pos2, w: f32, h: f32) -> Rect {
    Rect::from_min_size(p, vec2(w, h))
}
pub fn box_at(r: Rect, x: f32, y: f32, w: f32, h: f32) -> Rect {
    rect(r.min + vec2(x, y), w, h)
}
pub fn at(r: Rect, x: f32, y: f32) -> Pos2 {
    r.min + vec2(x, y)
}
pub fn child(ui: &mut Ui, r: Rect, id: impl std::hash::Hash) -> Ui {
    let mut child = ui.new_child(
        UiBuilder::new()
            .id_salt(id)
            .max_rect(r)
            .layout(Layout::top_down(Align::Min)),
    );
    child.set_clip_rect(r.intersect(ui.clip_rect()));
    child
}
pub fn label(ui: &Ui, p: Pos2, text: impl AsRef<str>, size: f32, c: Color32, bold: bool) {
    ui.painter()
        .text(p, Align2::LEFT_CENTER, text.as_ref(), font(size, bold), c);
}
pub fn centered(ui: &Ui, p: Pos2, text: &str, size: f32, c: Color32, bold: bool) {
    ui.painter()
        .text(p, Align2::CENTER_CENTER, text, font(size, bold), c);
}
pub fn right(ui: &Ui, p: Pos2, text: impl AsRef<str>, size: f32, c: Color32, bold: bool) {
    ui.painter()
        .text(p, Align2::RIGHT_CENTER, text.as_ref(), font(size, bold), c);
}
pub fn ellipsis(ui: &Ui, p: Pos2, width: f32, text: &str, size: f32, c: Color32, bold: bool) {
    let job = egui::text::LayoutJob::simple_singleline(text.to_owned(), font(size, bold), c);
    let galley = ui.painter().layout_job(egui::text::LayoutJob {
        wrap: egui::text::TextWrapping::truncate_at_width(width.max(0.)),
        ..job
    });
    ui.painter()
        .galley(p - vec2(0., galley.size().y / 2.), galley, c);
}
pub fn hit(ui: &Ui, r: Rect, id: impl std::hash::Hash) -> Response {
    ui.interact(r, ui.id().with(id), Sense::click())
        .on_hover_cursor(CursorIcon::PointingHand)
}
pub fn icon(ui: &Ui, name: &str, p: Pos2, size: f32, c: Color32) {
    let data: &'static [u8] = match name {
        "AlertCircle" => include_bytes!("../../assets/icons/AlertCircle.svg"),
        "ArrowDown" => include_bytes!("../../assets/icons/ArrowDown.svg"),
        "ArrowLeft" => include_bytes!("../../assets/icons/ArrowLeft.svg"),
        "ArrowRight" => include_bytes!("../../assets/icons/ArrowRight.svg"),
        "ArrowUp" => include_bytes!("../../assets/icons/ArrowUp.svg"),
        "ArrowUpCircle" => include_bytes!("../../assets/icons/ArrowUpCircle.svg"),
        "Box" => include_bytes!("../../assets/icons/Box.svg"),
        "Boxes" => include_bytes!("../../assets/icons/Boxes.svg"),
        "ChartNoAxesCombined" => include_bytes!("../../assets/icons/ChartNoAxesCombined.svg"),
        "Check" => include_bytes!("../../assets/icons/Check.svg"),
        "CheckCircle2" => include_bytes!("../../assets/icons/CheckCircle2.svg"),
        "ChevronDown" => include_bytes!("../../assets/icons/ChevronDown.svg"),
        "ChevronRight" => include_bytes!("../../assets/icons/ChevronRight.svg"),
        "CircleHelp" => include_bytes!("../../assets/icons/CircleHelp.svg"),
        "Clock" => include_bytes!("../../assets/icons/Clock.svg"),
        "Code2" => include_bytes!("../../assets/icons/Code2.svg"),
        "Cpu" => include_bytes!("../../assets/icons/Cpu.svg"),
        "Database" => include_bytes!("../../assets/icons/Database.svg"),
        "Download" => include_bytes!("../../assets/icons/Download.svg"),
        "ExternalLink" => include_bytes!("../../assets/icons/ExternalLink.svg"),
        "Eye" => include_bytes!("../../assets/icons/Eye.svg"),
        "EyeOff" => include_bytes!("../../assets/icons/EyeOff.svg"),
        "FileText" => include_bytes!("../../assets/icons/FileText.svg"),
        "Folder" => include_bytes!("../../assets/icons/Folder.svg"),
        "FolderGit2" => include_bytes!("../../assets/icons/FolderGit2.svg"),
        "HardDrive" => include_bytes!("../../assets/icons/HardDrive.svg"),
        "KeyRound" => include_bytes!("../../assets/icons/KeyRound.svg"),
        "Layers3" => include_bytes!("../../assets/icons/Layers3.svg"),
        "LayoutDashboard" => include_bytes!("../../assets/icons/LayoutDashboard.svg"),
        "ListChecks" => include_bytes!("../../assets/icons/ListChecks.svg"),
        "LockKeyhole" => include_bytes!("../../assets/icons/LockKeyhole.svg"),
        "LogOut" => include_bytes!("../../assets/icons/LogOut.svg"),
        "MemoryStick" => include_bytes!("../../assets/icons/MemoryStick.svg"),
        "Menu" => include_bytes!("../../assets/icons/Menu.svg"),
        "Moon" => include_bytes!("../../assets/icons/Moon.svg"),
        "MoreHorizontal" => include_bytes!("../../assets/icons/MoreHorizontal.svg"),
        "Network" => include_bytes!("../../assets/icons/Network.svg"),
        "Pause" => include_bytes!("../../assets/icons/Pause.svg"),
        "Play" => include_bytes!("../../assets/icons/Play.svg"),
        "Plus" => include_bytes!("../../assets/icons/Plus.svg"),
        "RefreshCw" => include_bytes!("../../assets/icons/RefreshCw.svg"),
        "RotateCcw" => include_bytes!("../../assets/icons/RotateCcw.svg"),
        "RotateCw" => include_bytes!("../../assets/icons/RotateCw.svg"),
        "ScrollText" => include_bytes!("../../assets/icons/ScrollText.svg"),
        "Search" => include_bytes!("../../assets/icons/Search.svg"),
        "Server" => include_bytes!("../../assets/icons/Server.svg"),
        "Settings" => include_bytes!("../../assets/icons/Settings.svg"),
        "Settings2" => include_bytes!("../../assets/icons/Settings2.svg"),
        "ShieldCheck" => include_bytes!("../../assets/icons/ShieldCheck.svg"),
        "Square" => include_bytes!("../../assets/icons/Square.svg"),
        "SquareTerminal" => include_bytes!("../../assets/icons/SquareTerminal.svg"),
        "Sun" => include_bytes!("../../assets/icons/Sun.svg"),
        "Trash2" => include_bytes!("../../assets/icons/Trash2.svg"),
        "X" => include_bytes!("../../assets/icons/X.svg"),
        _ => return,
    };
    Image::from_bytes(format!("bytes://{name}.svg"), data)
        .tint(c)
        .paint_at(ui, Rect::from_center_size(p, Vec2::splat(size)));
}
pub fn service_icon(ui: &Ui, name: &str, p: Pos2) {
    let n = name.to_ascii_lowercase().replace(['-', '_'], "");
    let image: Option<(&str, &'static [u8])> = match n.as_str() {
        s if s.contains("adguard") => Some((
            "adguard",
            include_bytes!("../../assets/services/adguard.svg"),
        )),
        s if s.contains("docker") => {
            Some(("docker", include_bytes!("../../assets/services/docker.svg")))
        }
        s if s.contains("grafana") => Some((
            "grafana",
            include_bytes!("../../assets/services/grafana.svg"),
        )),
        s if s.contains("homeassistant") => Some((
            "homeassistant",
            include_bytes!("../../assets/services/homeassistant.svg"),
        )),
        s if s.contains("immich") => {
            Some(("immich", include_bytes!("../../assets/services/immich.svg")))
        }
        s if s.contains("jellyfin") => Some((
            "jellyfin",
            include_bytes!("../../assets/services/jellyfin.svg"),
        )),
        s if s.contains("mariadb") => Some((
            "mariadb",
            include_bytes!("../../assets/services/mariadb.svg"),
        )),
        s if s.contains("nextcloud") => Some((
            "nextcloud",
            include_bytes!("../../assets/services/nextcloud.svg"),
        )),
        s if s.contains("nginx") => {
            Some(("nginx", include_bytes!("../../assets/services/nginx.svg")))
        }
        s if s.contains("pihole") => {
            Some(("pihole", include_bytes!("../../assets/services/pihole.svg")))
        }
        s if s.contains("plex") => Some(("plex", include_bytes!("../../assets/services/plex.svg"))),
        s if s.contains("portainer") => Some((
            "portainer",
            include_bytes!("../../assets/services/portainer.svg"),
        )),
        s if s.contains("postgres") => Some((
            "postgres",
            include_bytes!("../../assets/services/postgresql.svg"),
        )),
        s if s.contains("prometheus") => Some((
            "prometheus",
            include_bytes!("../../assets/services/prometheus.svg"),
        )),
        s if s.contains("redis") => {
            Some(("redis", include_bytes!("../../assets/services/redis.svg")))
        }
        s if s.contains("traefik") => Some((
            "traefik",
            include_bytes!("../../assets/services/traefikproxy.svg"),
        )),
        s if s.contains("uptimekuma") => Some((
            "uptimekuma",
            include_bytes!("../../assets/services/uptimekuma.svg"),
        )),
        s if s.contains("vaultwarden") => Some((
            "vaultwarden",
            include_bytes!("../../assets/services/vaultwarden.svg"),
        )),
        _ => None,
    };
    ui.painter().rect_filled(
        Rect::from_center_size(p, Vec2::splat(37.)),
        10,
        Theme::new(ui.visuals().dark_mode).hover,
    );
    if let Some((id, bytes)) = image {
        Image::from_bytes(format!("bytes://service-{id}.svg"), bytes)
            .paint_at(ui, Rect::from_center_size(p, Vec2::splat(22.)));
    } else {
        icon(ui, "Box", p, 21., BLUE)
    }
}
pub fn tool(ui: &Ui, t: Theme, p: Pos2, i: &str, name: &str) -> bool {
    let r = Rect::from_center_size(p, Vec2::splat(30.));
    let res = hit(ui, r, (i, name)).on_hover_text(name);
    if res.hovered() {
        ui.painter().rect_filled(r, 8, t.soft);
    }
    icon(
        ui,
        i,
        p,
        17.,
        if res.hovered() { t.primary } else { t.muted },
    );
    res.clicked()
}
pub fn brand(ui: &Ui, t: Theme, p: Pos2) {
    Image::new(egui::include_image!("../../assets/logo.svg")).paint_at(ui, rect(p, 36., 36.));
    label(ui, p + vec2(46., 18.), "DockPilot", 23., t.text, true)
}
pub fn art(ui: &Ui, r: Rect) {
    Image::new(egui::include_image!("../../assets/server.svg")).paint_at(ui, r)
}
pub fn pill(ui: &Ui, p: Pos2, title: &str, color: Color32) -> f32 {
    let w = ui
        .painter()
        .layout_no_wrap(title.into(), font(12., true), color)
        .size()
        .x
        + 33.;
    ui.painter()
        .rect_filled(rect(p, w, 25.), 13, color.gamma_multiply(0.095));
    ui.painter().circle_filled(p + vec2(13., 12.5), 3.3, color);
    label(ui, p + vec2(23., 12.), title, 12., color, true);
    w
}
fn field(
    ui: &mut Ui,
    r: Rect,
    title: &str,
    value: &mut String,
    hint: &str,
    secret: bool,
    t: Theme,
) -> Response {
    label(ui, at(r, 0., 6.), title, 13., t.body, true);
    let f = TextEdit::singleline(value)
        .hint_text(hint)
        .password(secret)
        .margin(Margin::symmetric(12, 11))
        .id_salt(title)
        .desired_width(r.width());
    let mut u = child(ui, r.expand(3.), title);
    u.put(box_at(r, 0., 22., r.width(), 43.), f)
}
impl Pilot {
    pub fn login_ui(&mut self, ctx: &Context, t: Theme) {
        CentralPanel::default().frame(Frame::new().fill(t.bg)).show(ctx,|ui|{
        let screen=ui.max_rect();
        let size=vec2((screen.width()-80.).min(995.),(screen.height()-126.).clamp(562.,625.));
        let r=Rect::from_center_size(screen.center()+vec2(0.,7.),size);
        let x=(screen.width()*0.04).min(70.);
        brand(ui,t,pos2(x,21.));
        let help=rect(pos2(screen.right()-x-170.,18.),170.,38.);
        icon(ui,"CircleHelp",help.left_center()+vec2(10.,0.),18.,t.body);
        label(ui,help.left_center()+vec2(28.,0.),"Aide à la connexion",13.,t.body,true);
        if hit(ui,help,"help").clicked(){self.form.help=true}
        for row in 0..(screen.height() as i32/24){
            for col in 0..(screen.width() as i32/24){
                let p=pos2(col as f32*24.+10.,row as f32*24.+12.);
                if !r.contains(p)&&p.y>90.&&p.y<screen.height()-90.{ui.painter().circle_filled(p,0.9,t.line);}
            }
        }
        let shadow=epaint::Shadow{offset:[0,12],blur:58,spread:0,color:rgb(0x14316c).gamma_multiply(0.09)};
        ui.painter().add(shadow.as_shape(r,25));
        ui.painter().rect(r,25,t.panel_bg,(1.,t.line),StrokeKind::Inside);
        let pane=box_at(r,size.x*0.51,11.,size.x*0.49-11.,size.y-22.);
        ui.painter().rect_filled(pane,18,if t.dark{rgb(0x1e355c)}else{rgb(0xdeebff)});
        let center=pane.center();
        let w=pane.width()*0.93;
        art(ui,Rect::from_center_size(center-vec2(0.,80.),vec2(w,w*0.765)));
        let ink=if t.dark{WHITE}else{rgb(0x18386d)};
        centered(ui,center+vec2(0.,113.),"Votre serveur, en un coup d’œil.",21.,ink,true);
        centered(ui,center+vec2(0.,150.),"Surveillez les performances et gérez",14.,ink,false);
        centered(ui,center+vec2(0.,171.),"vos conteneurs depuis un seul endroit.",14.,ink,false);
        centered(ui,pane.center_bottom()-vec2(0.,32.),"Connexion SSH chiffrée",12.,ink,true);
        let a=box_at(r,48.,(r.height()-530.)*0.5,r.width()*0.51-97.,530.);
        let w=a.width();
        if !self.form.loading && ui.put(box_at(a,w-181.,-4.,54.,33.),Button::new("API")).clicked(){self.open_api();return;}
        let f=&mut self.form;
        ui.painter().circle_filled(at(a,5.,12.),4.,GREEN);
        label(ui,at(a,18.,12.),"CONNEXION SSH",11.,t.primary,true);
        if !f.loading && ui.put(box_at(a,w-122.,-4.,122.,33.),Button::new("Profils SSH")).clicked(){f.open_profiles();}
        label(ui,at(a,0.,54.),"Connectez votre serveur",27.,t.text,true);

        let mut login=false;
        let mut show_demo=false;
        let mut form=child(ui,a.expand(4.),"login");
        if f.loading{form.disable();}
        f.access_tabs(&form,t,box_at(a,0.,76.,w,38.));
        field(&mut form,box_at(a,0.,122.,w-103.,68.),"Adresse IP",&mut f.host,"192.168.1.42",false,t);
        field(&mut form,box_at(a,w-88.,122.,88.,68.),"Port",&mut f.port,"22",false,t);
        field(&mut form,box_at(a,0.,205.,w,68.),if f.access==access::Mode::Direct {"Identifiant SSH"} else {"Compte standard"},&mut f.user,if f.access==access::Mode::Direct {"root"} else {"alex"},false,t);
        if f.access==access::Mode::Observe && form.put(box_at(a,w-157.,195.,157.,28.),Button::new("Configurer la lecture")).clicked(){f.choose_access=true;}
        if f.access.elevated() { f.access_button(&mut form,t,box_at(a,w-157.,195.,157.,28.)); }
        let tabs=box_at(a,0.,284.,w,46.);
        form.painter().rect(tabs,11,t.bg,(1.,t.line),StrokeKind::Inside);
        for (i,key) in [false,true].into_iter().enumerate(){
            let b=box_at(tabs,i as f32*w/2.+4.,4.,w/2.-8.,38.);
            let active=f.by_key==key;
            if active{form.painter().rect(b,8,t.panel_bg,(1.,t.line),StrokeKind::Inside);}
            let c=if active{t.primary}else{t.muted};
            icon(&form,if key{"KeyRound"}else{"LockKeyhole"},b.center()-vec2(if key{36.}else{53.},0.),16.,c);
            centered(&form,b.center()+vec2(11.,0.),if key{"Clé SSH"}else{"Mot de passe"},13.,c,true);
            if hit(&form,b,i).clicked()&&!active{f.set_key_auth(key);}
        }
        #[cfg(not(target_os = "android"))]
        if f.by_key{
            let file=box_at(a,0.,335.,w,31.);
            let title=std::path::Path::new(&f.key).file_name().and_then(|n|n.to_str()).unwrap_or("Choisir la clé privée…");
            #[cfg(not(target_os = "android"))]
            if form.put(file,Button::new(title)).clicked()&&let Some(path)=rfd::FileDialog::new().set_title("Choisir la clé privée SSH").pick_file(){f.key=path.display().to_string()}
        }
        let y=if f.by_key{373.}else{347.};
        let response=field(&mut form,box_at(a,0.,y,w-36.,68.),if f.by_key{"Phrase secrète (facultative)"}else{"Mot de passe SSH"},&mut f.password,if f.by_key{"Si la clé est chiffrée"}else{"Votre mot de passe"},!f.show,t);
        if tool(&form,t,at(a,w-15.,y+44.),if f.show{"EyeOff"}else{"Eye"},"Afficher ou masquer"){f.show = !f.show}
        if response.lost_focus()&&ctx.input(|i|i.key_pressed(Key::Enter)){login=true}
        let b=box_at(a,0.,y+81.,w,44.);
        let res=hit(&form,b,"connect");
        form.painter().rect_filled(b,10,if res.hovered(){rgb(0x154cde)}else{BLUE});
        centered(&form,b.center()-vec2(9.,0.),if f.loading{"Connexion…"}else{"Se connecter"},14.,WHITE,true);
        icon(&form,"ArrowRight",b.center()+vec2(53.,0.),18.,WHITE);
        login|=res.clicked();
        let demo=box_at(a,0.,y+133.,w,28.);
        centered(&form,demo.center(),"Explorer la démo   ›",13.,t.primary,true);
        if hit(&form,demo,"demo").clicked(){show_demo=true}
        label(ui,pos2(x,screen.bottom()-22.),concat!("DockPilot ", env!("DOCKPILOT_VERSION"), "  ·  Rust"),12.,t.muted,false);
        right(ui,pos2(screen.right()-x,screen.bottom()-22.),if f.rotation.is_some() {"Réassociation en attente · Profils SSH pour annuler"}else if f.access==access::Mode::Observe {"Lecture seule · Compte dédié et agent de lecture préinstallé"} else {"Administration · Expiration après 15 minutes sans activité"},12.,t.muted,false);
        if f.help{
            let popup=Modal::new(Id::new("help_dialog")).frame(t.panel()).show(ctx,|ui|{
                ui.set_width(470.);heading(ui,"Connexion au serveur");
                ui.label("Indiquez l’IP du serveur Linux, le port SSH (22 par défaut) et un compte autorisé à gérer Docker. Préférez une clé privée SSH lorsque le serveur le permet.");
                ui.label("Connexion directe de root désactivée ? Choisissez Standard puis root, entrez votre identifiant habituel et cliquez sur Root via su pour choisir une autre méthode.");
                ui.label("Comparez l’empreinte au premier accès avec celle obtenue sur une console de confiance du serveur, par exemple pour une clé Ed25519.");
                ui.monospace("ssh-keygen -lf /etc/ssh/ssh_host_ed25519_key.pub");
                ui.label("À la connexion, DockPilot transfère un auxiliaire Rust temporaire adapté au processeur du serveur. L’installation permanente du collecteur reste facultative.");
                if btn(ui,"Fermer"){f.help=false;}
            });
            if popup.should_close(){f.help=false}
        }
        if !f.error.is_empty(){
            let m=Modal::new(Id::new("login_error")).frame(t.panel()).show(ctx,|ui|{ui.set_width(400.);heading(ui,"Connexion impossible");ui.label(&f.error);if primary(ui,"Compris"){f.error.clear();}});
            if m.should_close(){f.error.clear();}
        }
        if show_demo{self.form.clear_credentials();self.state.demo=Some(Default::default());ctx.request_repaint();}
        else if login{self.login()}
    });
    }
}

#[test]
fn reading_palette_reaches_normal_text_contrast() {
    fn luminance(c: Color32) -> f64 {
        let [r, g, b] = c.to_array()[..3]
            .try_into()
            .map(|rgb: [u8; 3]| {
                rgb.map(|channel| {
                    let v = f64::from(channel) / 255.;
                    if v <= 0.04045 {
                        v / 12.92
                    } else {
                        ((v + 0.055) / 1.055).powf(2.4)
                    }
                })
            })
            .unwrap();
        0.2126 * r + 0.7152 * g + 0.0722 * b
    }
    let test = |fg, bg| {
        let (x, y) = (luminance(fg), luminance(bg));
        let ratio = (x.max(y) + 0.05) / (x.min(y) + 0.05);
        assert!(ratio >= 4.5, "{fg:?} on {bg:?} has contrast {ratio:.2}");
    };
    for dark in [false, true] {
        let t = Theme::new(dark);
        for bg in [t.panel_bg, t.bg] {
            for fg in [t.text, t.body, t.green, t.muted, t.danger(), t.primary] {
                test(fg, bg);
            }
        }
    }
    test(WHITE, RED);
    test(WHITE, BLUE);
}
