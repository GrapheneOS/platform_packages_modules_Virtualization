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
use super::host_application::WlHostApplication;
use crate::messages::{HostBufferReference, HostSurfaceId, WlHostCommitInfo, WlSurfaceRole};

impl WlHostApplication {
    fn remove_surface_from_toplevel_parent(
        &mut self,
        id: HostSurfaceId,
        parent: Option<HostSurfaceId>,
    ) {
        if let Some(parent_id) = parent {
            if let Some(parent_surface) = self.surface_id_map.get_mut(&parent_id) {
                parent_surface.assigned_surfaces.retain(|current_id| id != *current_id);
            }
        }
    }

    fn remove_surface_from_immediate_parent(
        &mut self,
        id: HostSurfaceId,
        parent: Option<HostSurfaceId>,
    ) {
        if let Some(parent_id) = parent {
            if let Some(parent_surface) = self.surface_id_map.get_mut(&parent_id) {
                parent_surface.immediate_descendants.retain(|current_id| id != *current_id);
            }
        }
    }

    fn add_surface_to_toplevel_parent(&mut self, id: HostSurfaceId, parent: Option<HostSurfaceId>) {
        if let Some(parent_id) = parent {
            if let Some(parent_surface) = self.surface_id_map.get_mut(&parent_id) {
                parent_surface.assigned_surfaces.push(id);

                // Add as a recently assigned child surface
                // This may require updates on the renderer on the next renderer
                // pass.
                parent_surface.reparented_surfaces.push(id);
            }
        }

        if let Some(surface) = self.surface_id_map.get_mut(&id) {
            surface.toplevel_parent = parent;
        }
    }

    fn add_surface_to_immediate_parent(
        &mut self,
        id: HostSurfaceId,
        parent: Option<HostSurfaceId>,
    ) {
        if let Some(parent_id) = parent {
            if let Some(parent_surface) = self.surface_id_map.get_mut(&parent_id) {
                parent_surface.immediate_descendants.push(id);
            }
        }

        if let Some(surface) = self.surface_id_map.get_mut(&id) {
            surface.immediate_parent = parent;
        }
    }

    fn commit_state_latch_child_updates(&mut self, id: HostSurfaceId) -> bool {
        let children = {
            let Some(children) = self.surface_id_map.get_mut(&id) else {
                return false;
            };
            (children.latch_deferred_commit(), children.immediate_descendants.clone())
        };

        let children_surfaces = children.1;
        let mut mapping_change: bool = false;

        // Handle the surface commit ONLY if there was a
        // pending latched commit
        if children.0.is_some() {
            mapping_change = self.handle_surface_commit(id);
        }

        for child_id in children_surfaces {
            if self.commit_state_latch_child_updates(child_id) {
                mapping_change = true;
            }
        }

        mapping_change
    }

    fn update_relative_z(&mut self, id: HostSurfaceId) {
        if let Some(surface_info) = self.surface_id_map.get_mut(&id) {
            surface_info.relative_z = surface_info.current_commit.z_relative_to_parent;
        }
    }

    pub fn assume_child_surface(
        &mut self,
        parent_id: HostSurfaceId,
        child_id: HostSurfaceId,
        relative_z: i32,
    ) {
        // Once the pending children have been feteched from the parent, it is assumed
        // that that vector has been cleared
        log::trace!("Parent {} assuming child {}", parent_id, child_id);

        // Add this surface as an immediate descendant of the parent and extract top level parent
        let toplevel_parent = {
            let Some(parent) = self.surface_id_map.get_mut(&parent_id) else {
                return;
            };
            parent.immediate_descendants.push(child_id);

            parent.toplevel_parent
        };

        // Add this to the top level if necessary, if None, we can assume that our parent
        // was already the top level.
        if let Some(toplevel_id) = toplevel_parent {
            if let Some(toplevel) = self.surface_id_map.get_mut(&toplevel_id) {
                toplevel.assigned_surfaces.push(child_id);
                toplevel.reparented_surfaces.push(child_id);
            }
        } else {
            // Parent was top level, also add the id to the assigned_surfaces vector
            if let Some(toplevel) = self.surface_id_map.get_mut(&parent_id) {
                toplevel.assigned_surfaces.push(child_id);
                toplevel.reparented_surfaces.push(child_id);
            }
        }

        // Now set up the information in the child structure
        let Some(child_surface) = self.surface_id_map.get_mut(&child_id) else {
            return;
        };

        // TODO: What if our parent is the top level?
        // If the parent type is a HostWindow/HostPopup, etc.
        // then both our toplevel parent and immediate parent should be the same.
        child_surface.toplevel_parent = toplevel_parent.or(Some(parent_id));
        child_surface.immediate_parent = Some(parent_id);
        child_surface.relative_z = Some(relative_z);
    }

    pub fn reparent_surface_before_destruction(&mut self, id: HostSurfaceId) {
        if let Some(surface) = self.surface_id_map.get_mut(&id) {
            // Set the default commit info
            surface.current_commit = WlHostCommitInfo::default();
        }

        // Run a reparent cycle on this surface
        self.reparent_surface(id);
    }

    pub fn reparent_surface(&mut self, id: HostSurfaceId) {
        // The reparenting uses the current "commit" stored in the surface structure
        // to perform its work
        let reparent_data = {
            let Some(surface) = self.surface_id_map.get(&id) else {
                return;
            };

            // Fetch the current surface data and commit info
            let new_immediate_parent = surface.current_commit.immediate_parent;
            let new_toplevel_parent = surface.current_commit.toplevel_parent;

            let old_immediate_parent = surface.immediate_parent;
            let old_toplevel_parent = surface.toplevel_parent;

            (new_immediate_parent, new_toplevel_parent, old_immediate_parent, old_toplevel_parent)
        };

        let different_immediate = reparent_data.0 != reparent_data.2;
        let different_toplevel = reparent_data.1 != reparent_data.3;

        let new_immediate = reparent_data.0;
        let new_toplevel = reparent_data.1;

        let old_immediate = reparent_data.2;
        let old_toplevel = reparent_data.3;

        if different_immediate {
            self.remove_surface_from_immediate_parent(id, old_immediate);
            self.add_surface_to_immediate_parent(id, new_immediate);
        }

        if different_toplevel {
            self.remove_surface_from_toplevel_parent(id, old_toplevel);
            self.add_surface_to_toplevel_parent(id, new_toplevel);
        }
    }

    pub fn commit_state_update(&mut self, id: HostSurfaceId, commit: &WlHostCommitInfo) -> bool {
        let children = {
            let Some(parent) = self.surface_id_map.get_mut(&id) else {
                return false;
            };

            // Save our commit and handle it
            parent.current_commit = commit.clone();

            // Claim ownership of pending child surfaces
            let pending_descendants = parent.pending_descendants.clone();
            parent.pending_descendants.clear();
            (parent.immediate_descendants.clone(), pending_descendants)
        };

        let immediate_children = children.0;
        let pending_children = children.1;

        // Handle the commit for the parent
        let mut mapping_change = self.handle_surface_commit(id);

        // Reparent THIS surface if this is not a subsurface
        // Adjust relative Z as necessary as well
        if commit.role_for_surface != WlSurfaceRole::Subsurface {
            self.reparent_surface(id);
            self.update_relative_z(id);
        }

        for pending_child in pending_children {
            // Actually parent these surfaces to us
            self.assume_child_surface(id, pending_child.0, pending_child.1);
        }

        // Latch pending deferred commits for all descendants of this surface
        for child_id in immediate_children {
            log::trace!("latched update for {}", child_id);
            if self.commit_state_latch_child_updates(child_id) {
                mapping_change = true;
            }

            if let Some(current_child) = self.surface_id_map.get_mut(&child_id) {
                // Perform our commits for only the immediate descendants of the surface
                current_child.latch_from_parent_commit();

                // For subsurfaces, reparent the immediate children of the parent surface
                // Also adjust the relative Z as well
                if current_child.current_commit.role_for_surface == WlSurfaceRole::Subsurface {
                    self.reparent_surface(child_id);
                    self.update_relative_z(child_id);
                }
            }
        }

        mapping_change
    }

    pub fn handle_surface_commit(&mut self, surface_id: HostSurfaceId) -> bool {
        let mut mapping_change: bool = false;

        {
            let Some(surface) = self.surface_id_map.get(&surface_id) else {
                return false;
            };
            let commit = surface.current_commit();
            let currently_mapped = surface.mapped;

            // If we have a new buffer attached, use it
            match &commit.buffer {
                Some(buffer_reference) => {
                    match buffer_reference {
                        HostBufferReference::NullBuffer => {
                            mapping_change = currently_mapped;
                            self.handle_surface_unmap(surface_id);
                        }
                        HostBufferReference::Buffer(buffer_id) => {
                            mapping_change = !currently_mapped;
                            self.handle_surface_map(surface_id, &commit);

                            // Add a buffer copy operation for this, it will be
                            // performed just before the composition process
                            self.add_pending_backing_store_copy(surface_id, *buffer_id);
                        }
                    }
                }
                None => {
                    // NO buffer change
                }
            }
        }

        if let Some(surface) = self.surface_id_map.get_mut(&surface_id) {
            let commit = surface.current_commit();

            // Change our surface offset in the case we are a popup surface
            if commit.role_for_surface == WlSurfaceRole::Popup
                || commit.host_surface_type.host_direct_type()
            {
                let our_offset = commit.surface_offset.unwrap_or((0, 0));
                surface.surface_offset = [our_offset.0, our_offset.1];
            }
        }

        mapping_change
    }
}
