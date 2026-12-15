use super::*;

impl Desk {
    pub(super) fn review(&mut self, ui: &mut Ui, r: Rect) {
        let t = self.ink;
        let a = &AGENTS[self.agent];
        let folio = self.layout == Layout::Folio;
        let detailed = folio || self.zoom == Some(Pane::Review);
        let pad = if r.width() > 450. { 23. } else { 16. };
        let (head, rest) = r.split_top_bottom_at_y(r.top() + if folio { 50. } else { 61. });
        let x = r.left() + pad;
        let end = r.right() - pad;
        let w = end - x;
        let y = head.center().y;
        fill(ui, r, 0, if folio { t.panel } else { t.bg });
        icon(ui, x + 7., y, Icon::Pr, t.accent);
        text(ui, x + 27., y, "PR Cockpit", strong(15.), t.text);
        text(ui, x + 125., y, a.pr, mono(12.5), t.dim);
        if icon_button(
            ui,
            end - 40.,
            y,
            Icon::Copy,
            "Copy pull request reference",
            t,
        ) {
            ui.ctx().copy_text(format!("{}{}", a.project, a.pr));
        }
        self.zoom_button(ui, head, Pane::Review, t);
        hline(ui, head.left(), head.bottom() - 1., head.width(), t.line);
        let (content, actions) = rest.split_top_bottom_at_y(rest.bottom() - 65.);
        let mut scroll = child(ui, content, ("review", self.agent));
        let session = &mut self.sessions[self.agent];
        ScrollArea::vertical().auto_shrink([false,false]).show(&mut scroll,|ui|{
            let start=ui.cursor().min.y;
            let mut y=start+if detailed{25.}else{21.};
            y=paragraph(ui,x,y,w,a.change,strong(if detailed{21.}else{17.}),t.text)+21.;
            icon(ui,x+6.,y,Icon::Git,t.dim);
            let branch=text(ui,x+23.,y,a.branch,mono(12.),t.sub);
            text(ui,branch.right()+9.,y,"→  main",mono(12.),t.dim);
            right(ui,end,y,"Open",strong(12.),t.green);
            y+=if detailed{35.}else{28.};
            hline(ui,x,y,w,t.line);
            y+=25.;
            let checks=hover(ui,rect(x-6.,y-15.,w+12.,30.),t);
            ui.painter().circle_stroke(pos2(x+8.,y),8.,(1.3,t.green));
            icon(ui,x+8.,y,Icon::Check,t.green);
            text(ui,x+29.,y,"All checks passed",strong(13.),t.text);
            right(ui,end-21.,y,"6 / 6",mono(12.),t.sub);
            icon(ui,end-5.,y,if session.checks{Icon::Down}else{Icon::Next},t.dim);
            if checks.clicked(){session.checks=!session.checks;}
            if session.checks {
                for name in ["Linux", "macOS", "Unit tests", "Integration", "Lint", "Preview"] {
                    y+=22.;
                    icon(ui,x+32.,y,Icon::Check,t.green);
                    text(ui,x+49.,y,name,sans(12.),t.sub);
                }
            }
            y+=35.;
            icon(ui,x+8.,y,Icon::Inbox,if session.reviewed{t.green}else{t.amber});
            text(ui,x+29.,y,if session.reviewed{"Review complete"}else{"Review requested"},sans(13.),t.sub);
            right(ui,end,y,"@theo",mono(12.),t.dim);
            y+=25.;
            hline(ui,x,y,w,t.line);
            y+=27.;
            text(ui,x,y,"Changed files",strong(13.),t.text);
            text(ui,x+99.,y,"3",mono(12.),t.dim);
            right(ui,end-41.,y,"+86",mono(12.),t.green);
            right(ui,end,y,"−14",mono(12.),t.red);
            y+=35.;
            let test_file=format!("tests/{}.rs",a.test);
            let files=[(a.file,42,8),("src/lib.rs",13,6),(test_file.as_str(),31,0)];
            for (index,(file,plus,minus)) in files.into_iter().enumerate(){
                if hover(ui,rect(x-6.,y-13.,w+12.,26.),t).on_hover_text("View diff").clicked(){
                    session.file=index;
                    if !detailed{self.zoom=Some(Pane::Review);}
                }
                let selected=detailed&&session.file==index;
                icon(ui,x+7.,y,Icon::File,if selected{t.accent}else{t.dim});
                text(ui,x+24.,y,file,mono(if w<360.{11.}else{12.}),if selected{t.accent}else{t.sub});
                right(ui,end-96.,y,&format!("+{plus}"),mono(11.5),t.green);
                right(ui,end-68.,y,&format!("−{minus}"),mono(11.5),t.red);
                for i in 0..8 {
                    let color=if i<plus*6/42+1{t.green}else if i<plus*6/42+1+(minus+4)/5{t.red}else{t.line};
                    fill(ui,rect(end-54.+i as f32*7.,y-4.,5.,8.),1,color);
                }
                y+=if detailed{32.}else{29.};
            }
            if detailed {
                y+=11.;
                let lines=match session.file{
                    0 if self.agent==0=>[(" ","    let key = req.key();"), ("−",a.before),("+",a.after),(" ","    Ok(feed.with_meta(meta))")],
                    0=>[(" ","    // Update state"), ("−",a.before),("+",a.after),(" ","    Ok(())")],
                    1=>[(" ","    let opts = config.load();"),("−","run(opts);"),("+","run(opts, metrics);"),(" ","    Ok(())")],
                    _=>[(" ","    let client = test_client();"),("+","let actual = client.run();"),("+","assert_eq!(actual, expected);"),(" ","}")],
                };
                let code=rect(x,y,w,182.);
                fill(ui,code,8,t.bg);
                icon(ui,x+19.,y+20.,Icon::Code,t.dim);
                text(ui,x+38.,y+20.,files[session.file].0,mono(12.),t.sub);
                right(ui,end-14.,y+20.,&format!("{} / 3",session.file+1),mono(11.),t.dim);
                y+=40.;
                hline(ui,x,y,w,t.line);
                for (offset,(sign,value)) in lines.iter().enumerate(){
                    let color=match *sign{"+"=>t.green,"−"=>t.red,_=>t.sub};
                    if *sign!=" "{fill(ui,rect(x+1.,y+1.,w-2.,34.),0,color.gamma_multiply(0.09));}
                    right(ui,x+35.,y+17.,&["36","37","37","38"][offset],mono(11.5),t.dim);
                    center(ui,x+56.,y+17.,sign,mono(13.),color);
                    text(ui,x+if *sign==" "{69.}else{94.},y+17.,value,mono(if w<440.{10.}else{12.5}),color);
                    y+=34.;
                }
                border(ui,code,8,t.line);
                y=code.bottom()+32.;
            }else if content.height()>390.{
                y+=4.;
                hline(ui,x,y,w,t.line);
                y+=25.;
            }
            if detailed||content.height()>390.{
                text(ui,x,y,"Review note",strong(13.),t.text);
                y+=18.;
                y=paragraph(ui,x,y,w,if self.agent==0{"The canary is healthy. Keep the 60-second TTL until we have a full day of traffic."}else{"The focused test passes. The full diff is ready for review."},sans(13.),t.sub);
            }
            ui.allocate_space(vec2(1.,y-start+15.));
        });
        let y = actions.center().y;
        let action = rect(x, y - 17., w, 34.);
        let b = hit(ui, action);
        fill(
            ui,
            action,
            7,
            if session.reviewed {
                t.wash
            } else if folio {
                t.text
            } else {
                t.inset
            },
        );
        if b.hovered() || !folio {
            border(ui, action, 7, if b.hovered() { t.accent } else { t.line });
        }
        let c = if session.reviewed {
            t.accent
        } else if folio {
            t.bg
        } else {
            t.text
        };
        icon(ui, action.center().x - 74., y, Icon::Check, c);
        center(
            ui,
            action.center().x + 9.,
            y,
            if session.reviewed {
                "Reviewed · Undo"
            } else {
                "Mark as reviewed"
            },
            strong(13.),
            c,
        );
        if b.clicked() {
            session.reviewed = !session.reviewed;
        }
    }
}
