//! Tells paired devices whether this computer can be controlled. Unlike the
//! control port it also answers during a session.
use super::{Port, Service};
use extend_computer_agent::{
    local_network::bind_stream_to_local_interface,
    session::{serve_presence, Presence},
};
use std::{
    net::{SocketAddr, TcpStream},
    sync::Arc,
};

pub(super) fn serve(service: &Arc<Service>, socket: TcpStream, from: SocketAddr) {
    service.admit(Port::Presence, socket, from.ip(), |ticket, socket| {
        let service = &ticket.service;
        if bind_stream_to_local_interface(&socket).is_err() {
            return;
        }
        // Checks are frequent and strangers can cause failures at will, so
        // neither is logged.
        let _ = serve_presence(socket, &service.identity, &service.state.trust, || {
            Presence {
                receiving: service.uinput_ready() && !service.stopping(),
                port: service.control_port,
                name: service.state.name(),
            }
        });
    });
}
