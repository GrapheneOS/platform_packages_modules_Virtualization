// Copyright 2026, The Android Open Source Project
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
use crate::messages::{HostBufferId, HostSurfaceId, WlSurfaceRole};
use smithay::reexports::wayland_server::Resource;
use smithay::reexports::wayland_server::backend::{ClientId, ObjectId};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::SerialCounter;
use std::collections::HashMap;

// use smithay::reexports::wayland_server::Resource;
use crate::pixel_blob::ShmPixelBlob;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DelegateClientResource {
    Buffer(HostBufferId, ObjectId),
    Surface(HostSurfaceId, ObjectId),
}

#[derive(Debug)]
pub struct WlBufferMapperData {
    pub buffer_id: u32,
    pub shm_blob: ShmPixelBlob,
}

#[derive(Debug)]
pub struct WlDelegateObjectMapperSurfaceInfo {
    pub assigned_role: Option<(WlSurfaceRole, ObjectId)>,
    pub surface_id: u32,
}

#[derive(Debug)]
pub struct WlDelegateObjectMapper {
    surface_to_id_map: HashMap<ObjectId, WlDelegateObjectMapperSurfaceInfo>,
    buffer_to_id_map: HashMap<ObjectId, WlBufferMapperData>,
    client_to_ids_map: HashMap<ClientId, Vec<DelegateClientResource>>,
    surface_counter: SerialCounter,
    buffer_counter: SerialCounter,
}

impl WlDelegateObjectMapper {
    pub fn new() -> Self {
        WlDelegateObjectMapper {
            surface_to_id_map: HashMap::new(),
            buffer_to_id_map: HashMap::new(),
            client_to_ids_map: HashMap::new(),
            surface_counter: SerialCounter::new(),
            buffer_counter: SerialCounter::new(),
        }
    }

    fn associate_resource_with_client(
        &mut self,
        client: ClientId,
        resource: DelegateClientResource,
    ) {
        if let Some(client_vec) = self.client_to_ids_map.get_mut(&client) {
            client_vec.push(resource);
        } else {
            let client_start = vec![resource];
            self.client_to_ids_map.insert(client, client_start);
        }
    }

    fn disassociate_resource_with_client(
        &mut self,
        client: ClientId,
        resource: DelegateClientResource,
    ) {
        let vec = self.client_to_ids_map.get_mut(&client);

        match vec {
            Some(vec) => {
                let mut x = vec.iter().enumerate();

                let index = x.find(|a| resource == *a.1);

                match index {
                    Some(idx) => {
                        vec.swap_remove(idx.0);
                    }
                    None => {}
                }
            }
            _ => {}
        }
    }

    // Remove records
    fn purge_client_resources(&mut self, resources: Vec<DelegateClientResource>) {
        for resource in resources {
            match resource {
                DelegateClientResource::Buffer(_, object_id) => {
                    self.buffer_to_id_map.remove(&object_id);
                }
                DelegateClientResource::Surface(_, object_id) => {
                    self.surface_to_id_map.remove(&object_id);
                }
            }
        }
    }

    fn find_object_id_for_buffer_id(
        &mut self,
        buffer_id: HostBufferId,
    ) -> Option<(usize, &ObjectId)> {
        let mut iterator = self.buffer_to_id_map.iter().enumerate();

        let index = iterator.find(|object| object.1.1.buffer_id == buffer_id);

        match index {
            Some(values) => Some((values.0, values.1.0)),
            None => None,
        }
    }

    fn find_object_id_for_surface_id(
        &mut self,
        surface_id: HostSurfaceId,
    ) -> Option<(usize, &ObjectId, Option<&WlDelegateObjectMapperSurfaceInfo>)> {
        let mut iterator = self.surface_to_id_map.iter().enumerate();

        let index = iterator.find(|object| object.1.1.surface_id == surface_id);

        match index {
            Some(values) => match &values.1.1.assigned_role {
                Some(_surface_info) => Some((values.0, values.1.0, Some(values.1.1))),
                None => Some((values.0, values.1.0, None)),
            },
            None => None,
        }
    }

    pub fn delegate_buffer_id_exists(&mut self, client: ClientId, object_id: ObjectId) -> bool {
        let mut iterator = self.buffer_to_id_map.iter().enumerate();

        let index = iterator.find(|object| *object.1.0 == object_id);

        match index {
            Some(_) => true,
            None => false,
        }
    }

    // We return the vector so we can instruct the delegate to perform any necessary
    // clean up on its end as well.
    pub fn client_disconnected(&mut self, client: ClientId) -> Option<Vec<DelegateClientResource>> {
        if let Some(vector) = self.client_to_ids_map.remove(&client) {
            self.purge_client_resources(vector.clone());
            Some(vector)
        } else {
            None
        }
    }

    pub fn get_buffer_info_from_id(&mut self, buffer_id: HostBufferId) -> Option<&ObjectId> {
        let buffer_data = self.find_object_id_for_buffer_id(buffer_id);

        if let Some(object) = buffer_data { Some(object.1) } else { None }
    }

    pub fn get_surface_info_from_id(
        &mut self,
        surface_id: HostSurfaceId,
    ) -> Option<(&ObjectId, Option<(WlSurfaceRole, &ObjectId)>)> {
        let surface_data = self.find_object_id_for_surface_id(surface_id);

        if let Some(object) = surface_data {
            match object.2 {
                Some(role_info) => {
                    // Surface might not have a role assigned
                    match &role_info.assigned_role {
                        Some(role) => Some((object.1, Some((role.0, &role.1)))),
                        _ => Some((object.1, None)),
                    }
                }
                None => Some((object.1, None)),
            }
        } else {
            None
        }
    }

    // If one does not exist in the map, create a new one
    pub fn get_buffer_id(&mut self, client: ClientId, object_id: ObjectId) -> HostBufferId {
        if let Some(buffer_mapper_data) = self.buffer_to_id_map.get(&object_id) {
            // Return the id as is
            buffer_mapper_data.buffer_id
        } else {
            let next_buffer_serial = self.buffer_counter.next_serial();
            let serial_as_buffer_id = HostBufferId::from(next_buffer_serial);
            self.buffer_to_id_map.insert(
                object_id.clone(),
                WlBufferMapperData {
                    buffer_id: serial_as_buffer_id,
                    shm_blob: ShmPixelBlob::default().into(),
                },
            );

            // Also insert this in the client map list
            self.associate_resource_with_client(
                client,
                DelegateClientResource::Buffer(serial_as_buffer_id, object_id),
            );

            serial_as_buffer_id
        }
    }

    pub fn get_shm_blob(&self, client: ClientId, object_id: ObjectId) -> Option<&ShmPixelBlob> {
        if let Some(buffer_mapper_data) = self.buffer_to_id_map.get(&object_id) {
            // Return the id as is
            Some(&buffer_mapper_data.shm_blob)
        } else {
            None
        }
    }

    pub fn get_shm_blob_mut(
        &mut self,
        client: ClientId,
        object_id: ObjectId,
    ) -> Option<&mut ShmPixelBlob> {
        if let Some(buffer_mapper_data) = self.buffer_to_id_map.get_mut(&object_id) {
            // Return the id as is
            Some(&mut buffer_mapper_data.shm_blob)
        } else {
            None
        }
    }

    pub fn get_surface_id_from_surface(&mut self, surface: &WlSurface) -> Option<HostSurfaceId> {
        let client = surface.client();
        let object = surface.id();

        match client {
            Some(surface_client) => {
                let id = surface_client.id();
                let surface_id = self.get_surface_id(id, object);
                Some(surface_id)
            }
            None => None,
        }
    }

    pub fn get_surface_id(&mut self, client: ClientId, object_id: ObjectId) -> HostSurfaceId {
        if let Some(surface_id) = self.surface_to_id_map.get(&object_id) {
            // Return the id as is
            surface_id.surface_id
        } else {
            // We are assigned a new id to a (supposedly) newly created surface
            // It will start with no role and role object assigned.
            let next_surface_serial = self.surface_counter.next_serial();
            let serial_as_surface_id = HostBufferId::from(next_surface_serial);
            self.surface_to_id_map.insert(
                object_id.clone(),
                WlDelegateObjectMapperSurfaceInfo {
                    assigned_role: None,
                    surface_id: serial_as_surface_id,
                },
            );

            self.associate_resource_with_client(
                client,
                DelegateClientResource::Surface(serial_as_surface_id, object_id),
            );

            serial_as_surface_id
        }
    }

    pub fn remove_surface_id(
        &mut self,
        client: ClientId,
        object_id: ObjectId,
    ) -> Option<HostSurfaceId> {
        if let Some(id) = self.surface_to_id_map.remove(&object_id) {
            self.disassociate_resource_with_client(
                client,
                DelegateClientResource::Surface(id.surface_id, object_id),
            );
            Some(id.surface_id)
        } else {
            None
        }
    }

    pub fn remove_buffer_id(
        &mut self,
        client: ClientId,
        object_id: ObjectId,
    ) -> Option<HostBufferId> {
        if let Some(buffer_mapper_data) = self.buffer_to_id_map.remove(&object_id) {
            self.disassociate_resource_with_client(
                client,
                DelegateClientResource::Buffer(buffer_mapper_data.buffer_id, object_id),
            );
            Some(buffer_mapper_data.buffer_id)
        } else {
            None
        }
    }

    pub fn assign_surface_role(
        &mut self,
        surface_object_id: ObjectId,
        role: WlSurfaceRole,
        role_object_id: ObjectId,
    ) -> Option<()> {
        if let Some(surface_info) = self.surface_to_id_map.get_mut(&surface_object_id) {
            if let Some(previous_role) = &surface_info.assigned_role {
                // We already have a role assigned, warn about this?
                log::trace!(
                    "surface {:?} already has a previously assigned role of {:?}",
                    surface_object_id,
                    previous_role.0
                );
            }

            surface_info.assigned_role = Some((role, role_object_id.clone()));
            return Some(());
        } else {
            panic!(
                "Attempting to assign role of {:?} to an non-existent object id {:?}",
                role, surface_object_id
            );
        }
    }

    pub fn remove_surface_role(&mut self, surface_object_id: ObjectId) {
        if let Some(surface_info) = self.surface_to_id_map.get_mut(&surface_object_id) {
            surface_info.assigned_role = None;
        }
    }

    pub fn get_role_for_surface(
        &mut self,
        surface_object_id: ObjectId,
    ) -> Option<(WlSurfaceRole, ObjectId)> {
        if let Some(surface_info) = self.surface_to_id_map.get_mut(&surface_object_id) {
            match &surface_info.assigned_role {
                Some(tuple) => return Some((tuple.0, tuple.1.clone())),
                _ => {}
            }
        }

        None
    }
}
