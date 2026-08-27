// Copyright 2025, The Android Open Source Project
//
// Licensed under the Apache License, Version 2.0 (the "License");
// you may not use this file except in compliance with the License.
// You may obtain a copy of the License at
//
//     http://www.apache.org/licenses/LICENSE-2.0
//
// Unless required by applicable law or agreed to in writing, software
// distributed under the License is distributed on an "AS IS" BASIS,
// WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
// See the License for the specific language governing permissions and
// limitations under the License.

use crate::aidl as I;
use anyhow::{Context, anyhow};
use avflog::LogResult;
use binder::{BinderFeatures, ExceptionCode, Interface, IntoBinderResult, SpIBinder, Strong};
use libc::VMADDR_PORT_ANY;
use log::info;
use rpc_servicemanager_aidl::aidl::android::os::IRpcProvider::Vsock::Vsock;
use rpcbinder::RpcServer;

// Helper function to reduce duplication when creating delegator binders.
fn create_delegator_binder<I>(
    name: &str,
    create_bn: impl FnOnce(Strong<I>) -> SpIBinder,
) -> binder::Result<SpIBinder>
where
    I: Interface + binder::FromIBinder + ?Sized,
{
    // Get the local service instance.
    // don't block this service while attempting to get a service for the client in the VM.
    let local_svc: Strong<I> = binder::check_interface(name)
        .context(format!("Failed to get {name} from IVirtualMachineService"))
        .or_service_specific_exception(-1)?;

    // Setup a delegator that wraps the service so we can proxy calls.
    // This is needed because we can't use a kernel binder from
    // another process for a new RpcServer.
    Ok(create_bn(local_svc))
}

pub fn get_service_connection_info(name: &str, cid: u32) -> binder::Result<(Vsock, RpcServer)> {
    // We currently only support the stats and authgraph service. It can be used as an
    // example to support more host services with this proxy pattern.
    let stats_service_instance =
        <I::BpStats as I::IStats>::get_descriptor().to_owned() + "/default";

    let hat_seed_service_instance =
        <I::BpAuthGraphKeyExchange as I::IAuthGraphKeyExchange>::get_descriptor().to_owned()
            + "/face";

    let secure_clock_service_instance =
        <I::BpSecureClock as I::ISecureClock>::get_descriptor().to_owned() + "/toscana";

    let service_binder = match name {
        name if name == stats_service_instance => {
            create_delegator_binder::<dyn I::IStats>(name, |delegate| {
                I::BnStats::new_binder(StatsDelegator { delegate }, BinderFeatures::default())
                    .as_binder()
            })?
        }
        name if name == hat_seed_service_instance => {
            create_delegator_binder::<dyn I::IAuthGraphKeyExchange>(name, |delegate| {
                I::BnAuthGraphKeyExchange::new_binder(
                    AuthGraphKeyExchangeDelegator { delegate },
                    BinderFeatures::default(),
                )
                .as_binder()
            })?
        }
        name if name == secure_clock_service_instance => {
            create_delegator_binder::<dyn I::ISecureClock>(name, |delegate| {
                I::BnSecureClock::new_binder(
                    SecureClockDelegator { delegate },
                    BinderFeatures::default(),
                )
                .as_binder()
            })?
        }
        _ => {
            return Err(anyhow!("Unknown service"))
                .with_log()
                .or_binder_exception(ExceptionCode::SECURITY);
        }
    };
    start_delegator_vsock_service(service_binder, name, cid)
}

// TODO(b/198785815) create a rust/ndk delegator and use that instead of writing our own.
struct StatsDelegator {
    delegate: Strong<dyn I::IStats>,
}

impl Interface for StatsDelegator {}

impl I::IStats for StatsDelegator {
    fn reportVendorAtom(&self, atom: &I::VendorAtom) -> binder::Result<()> {
        self.delegate.reportVendorAtom(atom)
    }
}

struct AuthGraphKeyExchangeDelegator {
    delegate: Strong<dyn I::IAuthGraphKeyExchange>,
}

impl Interface for AuthGraphKeyExchangeDelegator {}

impl I::IAuthGraphKeyExchange for AuthGraphKeyExchangeDelegator {
    fn create(&self) -> binder::Result<I::SessionInitiationInfo> {
        self.delegate.create()
    }

    fn init(
        &self,
        peer_pub_key: &I::PubKey,
        peer_id: &I::Identity,
        peer_nonce: &[u8],
        peer_version: i32,
    ) -> binder::Result<I::KeInitResult> {
        self.delegate.init(peer_pub_key, peer_id, peer_nonce, peer_version)
    }

    fn finish(
        &self,
        peer_pub_key: &I::PubKey,
        peer_id: &I::Identity,
        peer_signature: &I::SessionIdSignature,
        peer_nonce: &[u8],
        peer_version: i32,
        own_key: &I::Key,
    ) -> binder::Result<I::SessionInfo> {
        self.delegate.finish(
            peer_pub_key,
            peer_id,
            peer_signature,
            peer_nonce,
            peer_version,
            own_key,
        )
    }

    fn authenticationComplete(
        &self,
        peer_signature: &I::SessionIdSignature,
        shared_keys: &[I::Arc; 2],
    ) -> binder::Result<[I::Arc; 2]> {
        self.delegate.authenticationComplete(peer_signature, shared_keys)
    }
}

struct SecureClockDelegator {
    delegate: Strong<dyn I::ISecureClock>,
}

impl Interface for SecureClockDelegator {}

impl I::ISecureClock for SecureClockDelegator {
    fn generateTimeStamp(&self, challenge: i64) -> binder::Result<I::TimeStampToken> {
        self.delegate.generateTimeStamp(challenge)
    }
}

fn start_delegator_vsock_service(
    binder: SpIBinder,
    name: &str,
    cid: u32,
) -> binder::Result<(Vsock, RpcServer)> {
    match RpcServer::new_vsock(binder, cid, VMADDR_PORT_ANY) {
        Ok((vm_server, assigned_port)) => {
            let port: i32 = assigned_port as i32;
            // two threads in case we need callbacks
            vm_server.set_max_threads(2);
            vm_server.start();
            info!("RpcServer proxy started for {name} on port {port}.");
            Ok((Vsock { port, cid: cid as i32 }, vm_server))
        }
        Err(err) => Err(anyhow!("Could not start RpcServer for {name}: {}", err))
            .with_log()
            .or_binder_exception(ExceptionCode::SECURITY),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct MockService;
    impl Interface for MockService {}
    impl I::IStats for MockService {
        fn reportVendorAtom(&self, _atom: &I::VendorAtom) -> binder::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn test_unknown_service_rejected() {
        let result = get_service_connection_info("android.hardware.unknown.IService/default", 123);
        assert!(result.is_err());
    }

    #[test]
    fn test_start_delegator_vsock_service() {
        let mock = I::BnStats::new_binder(MockService, BinderFeatures::default());
        let result = start_delegator_vsock_service(mock.as_binder(), "test_service", 123);
        if let Ok((vsock, _server)) = result {
            assert_eq!(vsock.cid, 123);
        }
    }
}
