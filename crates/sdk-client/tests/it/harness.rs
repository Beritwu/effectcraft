//! The test harness: a wire server over the D00-01 bench fixture (the 720-frame performance copy)
//! and a handshaked client, plus a small text-layer session for the type-validation tests.

use std::net::SocketAddr;
use std::sync::Arc;

use effectcraft_contracts::ids::{CompId, LayerId, PropertyUid};
use effectcraft_contracts::ops::Target;
use effectcraft_engine::Session;
use effectcraft_engine::color::Label;
use effectcraft_engine::keyframe::TextDoc;
use effectcraft_engine::project::{Comp, ItemKind, LayerSource, Project, Solid, build};
use effectcraft_engine::time::FrameRate;
use effectcraft_host::fixtures::{self, BenchFixture};
use effectcraft_sdk_client::client::{ClientBudgets, ExternalSdkClient};
use effectcraft_sdk_client::server::{SdkWireServer, WireBudgets};

/// A session holding the 720-frame bench fixture (the same input D01-07 benchmarks on).
pub fn bench_session() -> (Session, BenchFixture) {
    let fx = fixtures::bench_fixture().expect("the bench fixture builds");
    let mut s = Session::default();
    s.replace_project(fx.project.clone(), None);
    (s, fx)
}

/// The bench test layer's `transform/scale` property, by identity.
pub fn bench_target(fx: &BenchFixture) -> Target {
    Target::new(CompId::new(fx.comp.0), LayerId::new(fx.test_layer.0), PropertyUid::new(fx.test_scale))
}

/// Halo A's `transform/scale` property in the bench fixture, by identity (a second, keyed object).
pub fn halo_a_scale(fx: &BenchFixture) -> Target {
    let comp = fx.project.comp(fx.comp).expect("the comp");
    let layer = comp.layer(fx.halo_a).expect("halo A");
    let uid = layer.props.prop("transform/scale").expect("halo A scale").uid;
    Target::new(CompId::new(fx.comp.0), LayerId::new(fx.halo_a.0), PropertyUid::new(uid))
}

/// A server + a connected client with the given budgets.
pub fn spawn(server_budgets: WireBudgets, client_budgets: ClientBudgets) -> (SdkWireServer, ExternalSdkClient, BenchFixture) {
    let (session, fx) = bench_session();
    let server = SdkWireServer::bind_with_baseline(session, Some(fx.project.clone()), server_budgets).expect("the server binds");
    let client = ExternalSdkClient::connect(server.addr(), server.token(), client_budgets).expect("the client handshakes");
    (server, client, fx)
}

/// [`spawn`] with default budgets on both sides.
pub fn live() -> (SdkWireServer, ExternalSdkClient, BenchFixture) {
    spawn(WireBudgets::default(), ClientBudgets::default())
}

/// A second client on the same server (its own connection, the same session).
pub fn second_client(server: &SdkWireServer) -> ExternalSdkClient {
    connect(server.addr(), server.token(), ClientBudgets::default())
}

/// Connect with the given budgets.
pub fn connect(addr: SocketAddr, token: &str, budgets: ClientBudgets) -> ExternalSdkClient {
    ExternalSdkClient::connect(addr, token, budgets).expect("the client handshakes")
}

/// A small session for the type-validation tests: one comp with a solid layer (numeric `scale`)
/// and a text layer (`text/sourceText`, kind `text`). Returns the session, the solid's scale and
/// the text layer's source-text targets.
pub fn text_session() -> (Session, Target, Target) {
    let mut project = Project::default();
    let comp = Comp::new(640, 360, FrameRate::FPS_30, FrameRate::FPS_30.tick_of(240));
    let cid = project.add_item("Main", Label::Sandstone, None, ItemKind::Comp(Arc::new(comp.clone())));
    let sid = project.add_item("Red Solid", Label::None, None, ItemKind::Solid(Solid { color: [1.0, 0.0, 0.0], width: 640, height: 360, pixel_aspect: 1.0 }));
    let solid = build::layer(&mut project, &comp, "Solid", LayerSource::Solid { item: sid }, (640, 360), None);
    let scale = solid.props.sub("transform").and_then(|g| g.get("scale")).map(|p| p.uid).expect("transform/scale");
    let mut text = build::layer(&mut project, &comp, "Title", LayerSource::Text, (640, 120), None);
    text.props.prop_mut("text/sourceText").expect("the text layer carries sourceText").value =
        effectcraft_engine::keyframe::Value::Text(Box::new(TextDoc { text: "Hello".into(), ..Default::default() }));
    let source = text.props.prop("text/sourceText").map(|p| p.uid).expect("text/sourceText");
    let (solid_id, text_id) = (solid.id, text.id);
    {
        let comp = project.comp_mut(cid).expect("the comp");
        comp.layers.push(solid);
        comp.layers.push(text);
    }
    let mut s = Session::default();
    s.replace_project(project, None);
    (
        s,
        Target::new(CompId::new(cid.0), LayerId::new(solid_id.0), PropertyUid::new(scale)),
        Target::new(CompId::new(cid.0), LayerId::new(text_id.0), PropertyUid::new(source)),
    )
}

/// The text session behind a wire server, with its two targets.
pub fn text_live() -> (SdkWireServer, ExternalSdkClient, Target, Target) {
    let (session, scale, source) = text_session();
    let server = SdkWireServer::bind(session, WireBudgets::default()).expect("the server binds");
    let client = ExternalSdkClient::connect(server.addr(), server.token(), ClientBudgets::default()).expect("the client handshakes");
    (server, client, scale, source)
}
