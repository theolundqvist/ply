use super::*;

pub(super) fn color(purpose: &str) -> u32 {
    match purpose {
        "status" => 0x97bdf4,
        "auto_effort" => 0xc3a3ec,
        _ => SOFT,
    }
}

pub(super) fn chart(series: &Value) -> Option<Div> {
    let bins = rows(&series["bins"]);
    let start = series["start"].as_i64()?;
    let interval = series["interval"].as_i64()?;
    let minutes = interval / 60_000;
    let cadence = match minutes {
        1 => "Per minute".to_owned(),
        n if n >= 60 => format!("Per {} hours", n / 60),
        n => format!("Per {n} min"),
    };
    let amounts = |bin: &Value| {
        let usd = &bin["usd"];
        let status = usd["status"].as_f64().unwrap_or_default();
        let effort = usd["auto_effort"].as_f64().unwrap_or_default();
        let total = usd
            .as_object()
            .into_iter()
            .flat_map(|m| m.values())
            .filter_map(Value::as_f64)
            .sum::<f64>();
        (status, effort, total)
    };
    let peak = bins.iter().map(|b| amounts(b).2).reduce(f64::max)?;
    let mut plot = row()
        .relative()
        .h(unit(66.))
        .items_end()
        .border_b_1()
        .border_color(rgb(0x505050));
    for y in [0., 0.5] {
        plot = plot.child(rule().absolute().top(relative(y)));
    }
    for (i, bin) in bins.iter().enumerate() {
        let (status, effort, total) = amounts(bin);
        let missing = bin["missing"].as_u64().unwrap_or_default();
        let count = bin["calls"].as_u64().unwrap_or_default();
        let from = start + i as i64 * interval;
        let mut hint = format!(
            "{}–{}  ·  {}  ·  {}",
            stamp(from, "%-d %b %H:%M"),
            stamp(from + interval, "%H:%M"),
            if count == 1 {
                "1 call".into()
            } else {
                format!("{count} calls")
            },
            price(&total.into(), &bin["missing"])
        );
        if missing > 0 {
            hint.push_str(&format!("  ·  {missing} unpriced"));
        }
        let mut bar = div()
            .id(("jev-bin", i))
            .flex_1()
            .min_w_0()
            .h_full()
            .px(unit(1.))
            .flex()
            .flex_col_reverse()
            .hover(|d| d.bg(rgb(0x444444)))
            .tooltip(move |_, cx| cx.new(|_| Tip(hint.clone().into())).into());
        for (purpose, amount) in [
            ("status", status),
            ("auto_effort", effort),
            ("other", total - status - effort),
        ] {
            if amount > 0. && peak > 0. {
                bar = bar.child(
                    div()
                        .w_full()
                        .h(relative((amount / peak) as f32))
                        .bg(rgb(color(purpose))),
                );
            }
        }
        if missing > 0 {
            bar = bar.child(
                div()
                    .absolute()
                    .bottom_0()
                    .w_full()
                    .h(unit(2.))
                    .bg(rgb(GOLD)),
            );
        }
        plot = plot.child(bar);
    }
    let format = if interval * bins.len() as i64 > DAY {
        "%-d %b"
    } else {
        "%H:%M"
    };
    let axis = row()
        .justify_between()
        .mt(unit(3.))
        .text_size(unit(12.))
        .child(label(stamp(start, format), DIM))
        .child(label(cadence, DIM))
        .child(label("Now", DIM));
    Some(div().mt(unit(6.)).mb(unit(5.)).child(plot).child(axis))
}
