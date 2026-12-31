//! A Matrix transaction belongs to one user. A local generation also
//! distinguishes a new watcher from a dismissed one still winding down.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct VerificationId {
    pub other_user_id: String,
    pub flow_id: String,
    pub generation: u64,
}

pub(crate) struct Requests<T> {
    active: Vec<(VerificationId, T)>,
    generation: u64,
}

impl<T> Default for Requests<T> {
    fn default() -> Self {
        Self {
            active: Vec::new(),
            generation: 0,
        }
    }
}

impl<T> Requests<T> {
    pub fn track(&mut self, user: &str, flow: &str, start: impl FnOnce(VerificationId) -> T) {
        if self
            .active
            .iter()
            .any(|(id, _)| id.other_user_id == user && id.flow_id == flow)
        {
            return;
        }
        self.generation += 1;
        let id = VerificationId {
            other_user_id: user.into(),
            flow_id: flow.into(),
            generation: self.generation,
        };
        let request = start(id.clone());
        self.active.push((id, request));
    }

    pub fn get(&self, id: &VerificationId) -> Option<&T> {
        self.active
            .iter()
            .find(|(key, _)| key == id)
            .map(|(_, value)| value)
    }

    pub fn remove(&mut self, id: &VerificationId) -> Option<T> {
        let index = self.active.iter().position(|(key, _)| key == id)?;
        Some(self.active.swap_remove(index).1)
    }

    pub fn drain(&mut self) -> impl Iterator<Item = T> {
        self.active.drain(..).map(|(_, value)| value)
    }
}

#[test]
fn actions_address_only_the_selected_watcher() {
    let mut requests = Requests::default();
    requests.track("alice", "shared", |_| 1);
    requests.track("bob", "shared", |_| 2);
    requests.track("alice", "shared", |_| panic!("duplicate watcher"));
    let alice = requests.active[0].0.clone();
    let bob = requests.active[1].0.clone();
    assert_eq!(requests.remove(&alice), Some(1));
    requests.track("alice", "shared", |_| 3);
    assert_eq!(requests.remove(&alice), None);
    assert_eq!(requests.get(&bob), Some(&2));
    assert_eq!(requests.active.len(), 2);
    assert_eq!(requests.remove(&bob), Some(2));
    assert_eq!(requests.drain().collect::<Vec<_>>(), [3]);
}

#[cfg(test)]
mod spec;
