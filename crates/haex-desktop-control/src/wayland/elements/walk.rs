//! Goes through what is in a window.

use std::collections::{HashMap, HashSet};

use futures_util::StreamExt;
use futures_util::future::join_all;
use futures_util::stream;
use tokio::time::{Instant, timeout_at};

use super::bus::*;
use super::meaning::{self, State, States};
use super::{By, Called, Found, Reach, Way};
use crate::elements::{LONGEST, MOST, cut};
use crate::error::Error;

/// How many elements are asked about themselves at the same time. An answer takes less time than the way of the question.
const AT_ONCE: usize = 32;
/// Newer programs put many elements around each one that a user sees.
const MOST_ASKED: usize = MOST * 5;
/// As GTK 4 calls itself. Older ones are "gtk".
const GTK: &str = "GTK";
const CHROMIUM: &str = "Chromium";

/// What is known of an element before it is asked itself.
struct Open {
    /// Its place in every element around it, so that the order can be made afterwards.
    place: Vec<usize>,
    node: Node,
    /// The name of the one around it.
    around: String,
}

/// The program whose window is listed.
pub(super) struct Program<'a> {
    bus: &'a Bus,
    window: Node,
    /// GTK 4 lets nobody give the focus to a field.
    is_gtk: bool,
    pub(super) is_chromium: bool,
}

impl<'a> Program<'a> {
    pub(super) async fn of(bus: &'a Bus, window: &Node) -> Self {
        let program = window.program();
        let toolkit = bus.get::<String>(&program, APPLICATION, "ToolkitName");
        let toolkit = toolkit.await.unwrap_or_default();
        Self {
            bus,
            window: window.clone(),
            is_gtk: toolkit == GTK,
            is_chromium: toolkit == CHROMIUM,
        }
    }

    /// Chromium lists what is in a window only after somebody asked for its attributes.
    pub(super) async fn begin(&self, window: &Node) {
        let asked = self.bus.ask(window, ACCESSIBLE, "GetAttributes", &());
        let _: Result<HashMap<String, String>, _> = asked.await;
    }

    /// Goes through the elements in the order in which the program holds them. After `end`, the rest is left out.
    pub(super) async fn within(&self, roots: Vec<Node>, end: Instant) -> Vec<Found> {
        let mut seen: HashSet<Node> = roots.iter().cloned().collect();
        let mut open: Vec<Open> = Vec::new();
        for (index, node) in roots.into_iter().enumerate() {
            open.push(Open {
                place: vec![index],
                node,
                around: String::new(),
            });
        }
        let mut all = Vec::new();
        // One step down with each round.
        while !open.is_empty() && seen.len() <= MOST_ASKED {
            let mut answers = stream::iter(open.drain(..))
                .map(|one| self.tell(one))
                .buffer_unordered(AT_ONCE);
            let mut next = Vec::new();
            loop {
                let Ok(answer) = timeout_at(end, answers.next()).await else {
                    tracing::warn!("a window takes too long to list its elements");
                    next.clear();
                    break;
                };
                let Some(told) = answer else { break };
                // One that goes away meanwhile is left out.
                if let Ok(Some(told)) = told {
                    let within = told.within.into_iter();
                    next.extend(within.filter(|one| seen.insert(one.node.clone())));
                    all.extend(told.found.map(|found| (told.place, found)));
                }
            }
            drop(answers);
            open = next;
        }
        if seen.len() > MOST_ASKED || all.len() > MOST {
            tracing::warn!("a window has more elements than can be listed");
        }
        all.sort_by(|(one, _), (other, _)| one.cmp(other));
        let mut all = named(all);
        all.truncate(MOST);
        all
    }

    /// `None` if it is not shown: then nothing in it is.
    async fn tell(&self, open: Open) -> Result<Option<Told>, Error> {
        let Open {
            place,
            node,
            around,
        } = open;
        let bus = self.bus;
        let states = states(bus, &node).await?;
        if !states.is_shown() {
            return Ok(None);
        }
        let interfaces = bus.ask::<_, Vec<String>>(&node, ACCESSIBLE, "GetInterfaces", &());
        let (number, name, interfaces) =
            tokio::try_join!(role(bus, &node), bus.name(&node), interfaces)?;
        let has = |what: &str| interfaces.iter().any(|one| one == what);
        let is_password = number == meaning::PASSWORD;
        let role = meaning::role(number, false);
        let is_field = is_password || role == "text field";
        // Also a link in a text that can be edited says that it can be.
        let edits = states.has(State::Editable) || is_field;
        let enabled = states.has(State::Sensitive);
        let value = async {
            if is_password {
                None
            } else if edits && has(TEXT) {
                content(bus, &node).await.ok()
            } else if let Some(value) = states.value(number) {
                Some(value)
            } else if has(VALUE) {
                let value = bus.get::<f64>(&node, VALUE, "CurrentValue").await;
                value.ok().map(|value| value.to_string())
            } else {
                None
            }
        };
        let way = async {
            if !enabled {
                return None;
            }
            let focus = (edits && !self.is_gtk && has(COMPONENT)).then_some(Way::Focus);
            if is_field {
                return focus;
            }
            // A list can also be told to choose an entry. But GTK 4 only marks it then, and does nothing that belongs to a click.
            if !has(ACTION) {
                return focus;
            }
            action(bus, &node, number).await.ok().flatten().or(focus)
        };
        let (children, value, way) = tokio::join!(children(bus, &node, is_password), value, way);
        let secret = is_password || edits && value.as_deref().is_some_and(meaning::is_hidden);
        // In Chromium the point before a row is a text in it.
        let may_be_point = role == "text" || is_row(role);
        let is_nameless = name.is_empty() || may_be_point && meaning::plain(&name).is_empty();
        let (shown, by) = if is_nameless {
            // Firefox gives a text to whatever holds it, such as a cell, and not to an element of its own.
            let text = if has(TEXT) && !edits {
                shown_text(bus, &node).await.unwrap_or_default()
            } else {
                String::new()
            };
            if text.is_empty() && way.is_some() {
                // A button with only a picture often has nothing but this.
                let more = description(bus, &node).await;
                (more.unwrap_or_default(), Some(By::Description))
            } else {
                (text, Some(By::Text))
            }
        } else {
            (cut(&name), None)
        };
        let called = by.filter(|_| !shown.is_empty()).map(|by| Called {
            node: node.clone(),
            by,
            text: shown.clone(),
        });
        let within = children.into_iter().enumerate().map(|(index, node)| Open {
            place: [&place[..], &[index]].concat(),
            node,
            around: shown.clone(),
        });
        let within = within.collect();
        // Many programs write the name of a button into it once more.
        let is_told = role == "text" && way.is_none() && shown == around;
        let found = Found {
            number: (node.clone(), number, String::new()),
            role: meaning::role(number, secret),
            secret,
            value: value.filter(|_| !secret),
            press: way.is_some(),
            set_text: enabled && states.takes_text() && has(EDITABLE),
            middle: None,
            name: shown,
            reach: Reach {
                node,
                name,
                role: number,
                way,
                called,
                row: None,
                window: self.window.clone(),
            },
        };
        Ok(Some(Told {
            place,
            found: (!is_told).then_some(found),
            within,
        }))
    }
}

/// What an element tells of itself, and what is in it.
struct Told {
    place: Vec<usize>,
    found: Option<Found>,
    within: Vec<Open>,
}

/// What is in a password field could be the password. A table may have more cells than anybody could count, so it is asked for
/// their number first, and then only for as many as fit into a list.
async fn children(bus: &Bus, node: &Node, is_password: bool) -> Vec<Node> {
    if is_password {
        return Vec::new();
    }
    let count: Result<i32, _> = bus.get(node, ACCESSIBLE, "ChildCount").await;
    match count.ok().and_then(|count| usize::try_from(count).ok()) {
        Some(0) => Vec::new(),
        Some(count) if count > MOST => {
            tracing::warn!("an element holds more than can be listed");
            let some = stream::iter(0..MOST as i32)
                .map(|at| bus.child(node, at))
                .buffered(AT_ONCE);
            some.filter_map(async |one| one.ok().flatten())
                .collect()
                .await
        }
        _ => bus.children(node).await.unwrap_or_default(),
    }
}

fn is_row(role: &str) -> bool {
    ["list item", "row", "tree item"].contains(&role)
}

/// An element that still looks for a name.
struct Nameless {
    place: Vec<usize>,
    at: usize,
    /// The first text in it, which something else in it is called after.
    taken: Option<Called>,
}

impl Nameless {
    /// Nothing more is in it.
    fn close(self, named: &mut [(Vec<usize>, Found)]) {
        let one = &mut named[self.at].1;
        // Anything else would look like the button in it.
        if let Some(taken) = self.taken.filter(|_| is_row(one.role)) {
            call(one, taken);
        }
    }
}

fn call(one: &mut Found, after: Called) {
    one.name = after.text.clone();
    one.reach.called = Some(after);
}

/// Rows of a list often have no name, but hold a text. Every row without a name, and every other element without one that can be
/// pressed or that has a value such as "selected", takes the first text in it that nothing nearer takes. What only holds others is
/// of no use if it still has none then.
fn named(all: Vec<(Vec<usize>, Found)>) -> Vec<Found> {
    let mut named: Vec<(Vec<usize>, Found)> = Vec::new();
    // Each one is in the one before it.
    let mut nameless: Vec<Nameless> = Vec::new();
    for (place, found) in all {
        while let Some(last) = nameless.pop_if(|last| !place.starts_with(&last.place)) {
            last.close(&mut named);
        }
        // Chromium puts a text into a group of its own, which stays in the list.
        let is_text = found.role == "text";
        let shows = is_text || found.role == "group" && found.reach.called.is_some();
        if shows
            && !found.press
            && !found.name.is_empty()
            && let Some(nearest) = nameless.pop()
        {
            let after = Called {
                node: found.reach.node.clone(),
                by: By::Text,
                text: found.name.clone(),
            };
            for around in &mut nameless {
                around.taken.get_or_insert_with(|| after.clone());
            }
            call(&mut named[nearest.at].1, after);
            if is_text {
                continue;
            }
        }
        let is_field = found.set_text || found.secret || found.role == "text field";
        let wants = found.press || found.value.is_some() || is_row(found.role);
        if found.name.is_empty() && wants && !is_field {
            nameless.push(Nameless {
                place: place.clone(),
                at: named.len(),
                taken: None,
            });
        }
        named.push((place, found));
    }
    while let Some(last) = nameless.pop() {
        last.close(&mut named);
    }
    in_rows(&mut named);
    let mut named: Vec<Found> = named.into_iter().map(|(_, found)| found).collect();
    for one in &mut named {
        one.press &= !(one.name.is_empty() && meaning::holds(one.role));
    }
    named
}

/// Notes for each element which row it is in.
fn in_rows(all: &mut [(Vec<usize>, Found)]) {
    let mut rows: Vec<(Vec<usize>, Called)> = Vec::new();
    for (place, found) in all {
        while rows.pop_if(|(row, _)| !place.starts_with(row)).is_some() {}
        if let Some((_, row)) = rows.last() {
            found.number.2 = row.text.clone();
            found.reach.row = Some(row.clone());
        }
        if is_row(found.role) && !found.name.is_empty() {
            let own = || Called {
                node: found.reach.node.clone(),
                by: By::Text,
                text: found.name.clone(),
            };
            let called = found.reach.called.clone().unwrap_or_else(own);
            rows.push((place.clone(), called));
        }
    }
}

/// What an element tells of itself beside its name.
pub(super) async fn description(bus: &Bus, node: &Node) -> Result<String, Error> {
    let text: String = bus.get(node, ACCESSIBLE, "Description").await?;
    Ok(cut(&text))
}

/// What an element that only shows a text shows.
pub(super) async fn shown_text(bus: &Bus, node: &Node) -> Result<String, Error> {
    let name = bus.name(node).await?;
    if meaning::plain(&name).is_empty() {
        Ok(meaning::plain(&content(bus, node).await?))
    } else {
        Ok(cut(&name))
    }
}

pub(super) async fn content(bus: &Bus, node: &Node) -> Result<String, Error> {
    let count: i32 = bus.get(node, TEXT, "CharacterCount").await?;
    let most = count.clamp(0, LONGEST as i32 + 1);
    let text: String = bus.ask(node, TEXT, "GetText", &(0_i32, most)).await?;
    Ok(cut(&text))
}

async fn action(bus: &Bus, node: &Node, role: u32) -> Result<Option<Way>, Error> {
    /// A field of GTK has about ten.
    const MOST: i32 = 20;
    let count: i32 = bus.get(node, ACTION, "NActions").await?;
    let names = (0..count.min(MOST)).map(async |at| {
        let name = bus.ask::<_, String>(node, ACTION, "GetName", &at).await;
        name.unwrap_or_default()
    });
    let names = join_all(names).await;
    let click = meaning::click(&names, role);
    Ok(click.map(|at| Way::Action(names[at].clone(), at as i32)))
}

pub(super) async fn states(bus: &Bus, node: &Node) -> Result<States, Error> {
    let told: Vec<u32> = bus.ask(node, ACCESSIBLE, "GetState", &()).await?;
    Ok(States::of(&told))
}

pub(super) async fn role(bus: &Bus, node: &Node) -> Result<u32, Error> {
    bus.ask(node, ACCESSIBLE, "GetRole", &()).await
}

#[cfg(test)]
#[path = "walk_tests.rs"]
mod tests;
