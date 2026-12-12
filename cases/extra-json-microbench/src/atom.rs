use std::{
  hash::{Hash, Hasher},
  sync::atomic::{AtomicU32, Ordering},
};

use ref_cast::RefCast;
use rustc_hash::{FxHashMap, FxHasher};

/// Minimal faithful mirror of `rspack_intern::Atom` + `AtomMap` +
/// `rspack_core::BuildInfoExtras`, generic over the JSON value type `V`.
#[derive(Clone, Default, Debug, PartialEq, Eq, Hash)]
#[repr(transparent)]
pub struct Atom(hstr::Atom);

impl Atom {
  #[inline]
  pub fn as_str(&self) -> &str {
    self.0.as_ref()
  }
}

impl From<&str> for Atom {
  #[inline]
  fn from(value: &str) -> Self {
    Self(hstr::Atom::from(value))
  }
}

impl From<String> for Atom {
  #[inline]
  fn from(value: String) -> Self {
    Self(hstr::Atom::from(value))
  }
}

#[inline]
fn hash_str_as_atom<H: Hasher>(value: &str, state: &mut H) {
  if let Some(atom) = hstr::inline_atom(value) {
    atom.hash(state);
    return;
  }
  let mut hasher = FxHasher::default();
  value.as_bytes().hash(&mut hasher);
  state.write_u64(hasher.finish());
}

#[derive(RefCast)]
#[repr(transparent)]
struct AtomQueryStr(str);

impl PartialEq for AtomQueryStr {
  #[inline]
  fn eq(&self, other: &Self) -> bool {
    self.0 == other.0
  }
}

impl Eq for AtomQueryStr {}

impl Hash for AtomQueryStr {
  #[inline]
  fn hash<H: Hasher>(&self, state: &mut H) {
    hash_str_as_atom(&self.0, state);
  }
}

impl std::borrow::Borrow<AtomQueryStr> for Atom {
  #[inline]
  fn borrow(&self) -> &AtomQueryStr {
    AtomQueryStr::ref_cast(self.as_str())
  }
}

#[derive(Clone, Copy)]
pub enum AtomRef<'a> {
  Atom(&'a Atom),
  Str(&'a str),
}

impl<'a> From<&'a Atom> for AtomRef<'a> {
  #[inline]
  fn from(value: &'a Atom) -> Self {
    Self::Atom(value)
  }
}

impl<'a> From<&'a str> for AtomRef<'a> {
  #[inline]
  fn from(value: &'a str) -> Self {
    Self::Str(value)
  }
}

#[derive(Debug)]
pub struct AtomMap<V> {
  inner: FxHashMap<Atom, V>,
}

impl<V> Default for AtomMap<V> {
  #[inline]
  fn default() -> Self {
    Self {
      inner: FxHashMap::default(),
    }
  }
}

#[allow(dead_code)]
impl<V> AtomMap<V> {
  #[inline]
  pub fn is_empty(&self) -> bool {
    self.inner.is_empty()
  }

  #[inline]
  pub fn len(&self) -> usize {
    self.inner.len()
  }

  #[inline]
  pub fn get<'key>(&self, key: impl Into<AtomRef<'key>>) -> Option<&V> {
    match key.into() {
      AtomRef::Atom(query) => self.inner.get(query),
      AtomRef::Str(value) => self.inner.get(AtomQueryStr::ref_cast(value)),
    }
  }

  #[inline]
  pub fn get_mut<'key>(&mut self, key: impl Into<AtomRef<'key>>) -> Option<&mut V> {
    match key.into() {
      AtomRef::Atom(query) => self.inner.get_mut(query),
      AtomRef::Str(value) => self.inner.get_mut(AtomQueryStr::ref_cast(value)),
    }
  }

  #[inline]
  pub fn contains_key<'key>(&self, key: impl Into<AtomRef<'key>>) -> bool {
    match key.into() {
      AtomRef::Atom(query) => self.inner.contains_key(query),
      AtomRef::Str(value) => self.inner.contains_key(AtomQueryStr::ref_cast(value)),
    }
  }

  #[inline]
  pub fn insert(&mut self, key: Atom, value: V) -> Option<V> {
    self.inner.insert(key, value)
  }

  #[inline]
  pub fn retain(&mut self, f: impl FnMut(&Atom, &mut V) -> bool) {
    self.inner.retain(f);
  }

  #[inline]
  pub fn iter(&self) -> std::collections::hash_map::Iter<'_, Atom, V> {
    self.inner.iter()
  }
}

impl<V> IntoIterator for AtomMap<V> {
  type Item = (Atom, V);
  type IntoIter = std::collections::hash_map::IntoIter<Atom, V>;

  #[inline]
  fn into_iter(self) -> Self::IntoIter {
    self.inner.into_iter()
  }
}

#[derive(Debug)]
struct BuildInfoExtraEntry<V> {
  value: V,
  version: u32,
}

static NEXT_VERSION: AtomicU32 = AtomicU32::new(1);

#[derive(Debug)]
pub struct BuildInfoExtras<V> {
  map: AtomMap<BuildInfoExtraEntry<V>>,
  version: u32,
}

impl<V> Default for BuildInfoExtras<V> {
  #[inline]
  fn default() -> Self {
    Self {
      map: AtomMap::default(),
      version: 0,
    }
  }
}

#[allow(dead_code)]
impl<V: PartialEq> BuildInfoExtras<V> {
  #[inline]
  fn next_version() -> u32 {
    loop {
      let version = NEXT_VERSION.fetch_add(1, Ordering::AcqRel);
      if version != 0 {
        return version;
      }
    }
  }

  #[inline]
  fn bump_version(version: &mut u32) -> u32 {
    let next = Self::next_version();
    *version = next;
    next
  }

  #[inline]
  pub fn is_empty(&self) -> bool {
    self.map.is_empty()
  }

  #[inline]
  pub fn len(&self) -> usize {
    self.map.len()
  }

  #[inline]
  pub fn get<'key>(&self, key: impl Into<AtomRef<'key>>) -> Option<&V> {
    self.map.get(key).map(|entry| &entry.value)
  }

  #[inline]
  pub fn contains_key<'key>(&self, key: impl Into<AtomRef<'key>>) -> bool {
    self.map.contains_key(key)
  }

  #[inline]
  pub fn iter(&self) -> impl Iterator<Item = (&Atom, &V)> {
    self.map.iter().map(|(k, e)| (k, &e.value))
  }

  #[inline]
  pub fn insert(&mut self, key: impl Into<Atom>, value: V) -> Option<V> {
    let key = key.into();
    if let Some(entry) = self.map.get_mut(&key) {
      if entry.value == value {
        return Some(value);
      }
      entry.version = Self::bump_version(&mut self.version);
      return Some(std::mem::replace(&mut entry.value, value));
    }
    let version = Self::bump_version(&mut self.version);
    self.map.insert(key, BuildInfoExtraEntry { value, version });
    None
  }

  pub fn replace(&mut self, map: AtomMap<V>) -> bool {
    let mut changed = false;
    self.map.retain(|key, _| {
      let keep = map.contains_key(key);
      if !keep {
        changed = true;
      }
      keep
    });

    let mut next_version = None;
    for (key, value) in map {
      match self.map.get_mut(&key) {
        Some(entry) if entry.value == value => {}
        Some(entry) => {
          let version = *next_version.get_or_insert_with(|| Self::bump_version(&mut self.version));
          entry.value = value;
          entry.version = version;
          changed = true;
        }
        None => {
          let version = *next_version.get_or_insert_with(|| Self::bump_version(&mut self.version));
          self.map.insert(key, BuildInfoExtraEntry { value, version });
          changed = true;
        }
      }
    }

    if changed && next_version.is_none() {
      Self::bump_version(&mut self.version);
    }
    changed
  }

  pub fn extend_from(&mut self, other: Self) {
    for (key, entry) in other.map {
      self.insert(key, entry.value);
    }
  }
}
