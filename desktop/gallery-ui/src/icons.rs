//! Small vector icons drawn in a 24 point box, independent of installed fonts.
use eframe::egui::{pos2, Color32, Painter, Pos2, Rect, Shape, Stroke};

#[derive(Clone, Copy)]
pub enum Icon {
    Photos,
    Heart,
    Download,
    Layers,
    Settings,
    Lock,
    Search,
    Tune,
    Down,
    Next,
    Back,
    Check,
    Close,
    Play,
    Pause,
    Restart,
    Computer,
    Chat,
    Add,
}

pub fn draw(p: &Painter, icon: Icon, center: Pos2, size: f32, ink: Color32) {
    let k = size / 24.;
    let at = |x: f32, y: f32| pos2(center.x + (x - 12.) * k, center.y + (y - 12.) * k);
    let stroke = Stroke::new(1.8 * k, ink);
    let path = |v: &[(f32, f32)]| {
        p.add(Shape::line(
            v.iter().map(|&(x, y)| at(x, y)).collect(),
            stroke,
        ));
    };
    let frame = |a, b, c, d| {
        p.rect_stroke(Rect::from_min_max(at(a, b), at(c, d)), 3. * k, stroke);
    };
    match icon {
        Icon::Photos => {
            frame(2., 3., 22., 21.);
            p.circle_filled(at(8., 9.), 2. * k, ink);
            path(&[(3., 18.), (9., 13.), (12., 16.), (17., 10.), (22., 15.)]);
        }
        Icon::Computer => {
            frame(2., 3., 22., 17.);
            path(&[(12., 17.), (12., 21.)]);
            path(&[(7., 21.), (17., 21.)]);
        }
        Icon::Chat => {
            path(&[
                (6., 4.),
                (18., 4.),
                (21., 7.),
                (21., 15.),
                (18., 18.),
                (11., 18.),
                (5., 22.),
                (5., 18.),
                (3., 15.),
                (3., 7.),
                (6., 4.),
            ]);
            path(&[(7., 10.), (17., 10.)]);
            path(&[(7., 13.5), (13., 13.5)]);
        }
        Icon::Heart => {
            let v = (0..=60)
                .map(|i| {
                    let t = std::f32::consts::TAU * i as f32 / 60.;
                    at(
                        12. + 9.6 * t.sin().powi(3),
                        11. - 0.60
                            * (13. * t.cos()
                                - 5. * (2. * t).cos()
                                - 2. * (3. * t).cos()
                                - (4. * t).cos()),
                    )
                })
                .collect();
            p.add(Shape::line(v, stroke));
        }
        Icon::Download => {
            path(&[(12., 2.), (12., 15.)]);
            path(&[(6., 9.), (12., 15.), (18., 9.)]);
            path(&[(3., 15.), (3., 20.), (21., 20.), (21., 15.)]);
        }
        Icon::Layers => {
            path(&[(2., 7.), (12., 2.), (22., 7.), (12., 12.), (2., 7.)]);
            for y in [12., 17.] {
                path(&[(2., y), (12., y + 5.), (22., y)]);
            }
        }
        Icon::Settings => {
            p.circle_stroke(center, 7. * k, stroke);
            p.circle_stroke(center, 3. * k, stroke);
            for i in 0..8 {
                let v = eframe::egui::Vec2::angled(i as f32 * std::f32::consts::FRAC_PI_4) * k;
                p.line_segment(
                    [center + v * 7., center + v * 10.],
                    Stroke::new(3. * k, ink),
                );
            }
        }
        Icon::Lock => {
            frame(4., 10., 20., 22.);
            path(&[
                (7., 10.),
                (7., 6.),
                (8., 3.5),
                (10., 2.),
                (14., 2.),
                (16., 3.5),
                (17., 6.),
                (17., 10.),
            ]);
            path(&[(12., 14.), (12., 18.)]);
        }
        Icon::Search => {
            p.circle_stroke(at(10., 10.), 7. * k, stroke);
            path(&[(15., 15.), (21., 21.)]);
        }
        Icon::Tune => {
            for (x, y) in [(15., 6.), (8., 12.), (15., 18.)] {
                path(&[(2., y), (x - 2., y)]);
                p.circle_stroke(at(x, y), 2. * k, stroke);
                path(&[(x + 2., y), (22., y)]);
            }
        }
        Icon::Down => path(&[(6., 9.), (12., 15.), (18., 9.)]),
        Icon::Next => path(&[(9., 6.), (15., 12.), (9., 18.)]),
        Icon::Back => {
            path(&[(11., 4.), (3., 12.), (11., 20.)]);
            path(&[(3., 12.), (22., 12.)]);
        }
        Icon::Check => path(&[(3., 12.), (9., 18.), (21., 5.)]),
        Icon::Close => {
            path(&[(5., 5.), (19., 19.)]);
            path(&[(5., 19.), (19., 5.)]);
        }
        Icon::Add => {
            path(&[(3., 12.), (21., 12.)]);
            path(&[(12., 3.), (12., 21.)]);
        }
        Icon::Play => {
            p.add(Shape::convex_polygon(
                vec![at(6., 3.), at(21., 12.), at(6., 21.)],
                ink,
                Stroke::NONE,
            ));
        }
        Icon::Pause => {
            for x in [8., 16.] {
                p.line_segment([at(x, 4.), at(x, 20.)], Stroke::new(4. * k, ink));
            }
        }
        Icon::Restart => {
            path(&[(3., 3.), (3., 10.), (10., 10.)]);
            p.add(Shape::line(
                (0..=30)
                    .map(|i| {
                        let t = -2.8 + i as f32 * 0.18;
                        at(12. + 9. * t.cos(), 12. + 9. * t.sin())
                    })
                    .collect(),
                stroke,
            ));
        }
    }
}
