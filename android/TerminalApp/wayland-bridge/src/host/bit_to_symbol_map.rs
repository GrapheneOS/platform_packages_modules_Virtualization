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
use std::{
    collections::HashMap,
    ops::{BitAnd, Shr, ShrAssign},
};

pub struct BitToValue<T> {
    pub bit_number: u32,
    pub bit_symbol: T,
}

#[derive(Debug)]
pub struct BitToSymbolMap<T> {
    previous_mask: u32,
    map: HashMap<u32, T>,
}

impl<T> Default for BitToSymbolMap<T> {
    fn default() -> Self {
        Self { previous_mask: 0, map: HashMap::new() }
    }
}

impl<T> BitToSymbolMap<T>
where
    T: Clone,
{
    pub fn set_translation(&mut self, _mask_to_symbol: Vec<BitToValue<T>>) {
        let mut translation_map: HashMap<u32, T> = HashMap::new();

        for mask_map in _mask_to_symbol {
            translation_map.insert(mask_map.bit_number, mask_map.bit_symbol);
        }

        self.map = translation_map;
        self.previous_mask = 0;
    }

    pub fn difference_set(&mut self, new_mask: u32) -> Vec<T> {
        let mut difference = new_mask ^ self.previous_mask;
        let mut symbol_list = Vec::new();

        if difference.count_ones() != 0 {
            let mut bit_base: u32 = 0;

            while difference != 0 {
                let trailing_zeroes = difference.trailing_zeros();
                let bit_of_interest = bit_base + trailing_zeroes;

                difference.shr_assign(trailing_zeroes + 1);

                let new_mask_shifted = new_mask.shr(bit_of_interest);

                // Test for set bits on the new_mask
                if new_mask_shifted.bitand(1) != 0 {
                    let bit_symbol = self.map.get(&bit_of_interest);

                    if let Some(symbol) = bit_symbol {
                        // Add it to the list, also ensure that the bit is one
                        symbol_list.push(symbol.clone());
                    }
                } else {
                    // Difference detected, but the bit is 0
                }

                bit_base = bit_base + trailing_zeroes + 1;
            }
            self.previous_mask = new_mask;
        }

        symbol_list
    }

    pub fn difference_clear(&mut self, new_mask: u32) -> Vec<T> {
        let mut difference = new_mask ^ self.previous_mask;
        let mut symbol_list = Vec::new();

        if difference.count_ones() != 0 {
            let mut bit_base: u32 = 0;

            while difference != 0 {
                let trailing_zeroes = difference.trailing_zeros();
                let bit_of_interest = bit_base + trailing_zeroes;

                difference.shr_assign(trailing_zeroes + 1);

                let new_mask_shifted = new_mask.shr(bit_of_interest);

                // Test for set bits on the new_mask
                if new_mask_shifted.bitand(1) == 0 {
                    let bit_symbol = self.map.get(&bit_of_interest);

                    if let Some(symbol) = bit_symbol {
                        // Add it to the list, also ensure that the bit is one
                        symbol_list.push(symbol.clone());
                    }
                } else {
                    // Difference detected, but the bit is 1
                }

                bit_base = bit_base + trailing_zeroes + 1;
            }
            self.previous_mask = new_mask;
        }

        symbol_list
    }
}
