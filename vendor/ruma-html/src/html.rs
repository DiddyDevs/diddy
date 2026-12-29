use std::{
    cell::{Cell, RefCell},
    collections::BTreeSet,
    fmt, io,
    iter::FusedIterator,
    rc::{Rc, Weak},
};

use as_variant::as_variant;
use html5ever::{
    Attribute, LocalName, QualName, TokenizerResult, local_name, ns,
    serialize::{Serialize, SerializeOpts, Serializer, TraversalScope, serialize},
    tendril::StrTendril,
    tokenizer::{BufferQueue, Token, TokenSink, TokenSinkResult, Tokenizer, TokenizerOpts},
    tree_builder::{NodeOrText, TreeBuilder, TreeBuilderOpts, TreeSink, create_element},
};
use tracing::debug;

#[cfg(feature = "matrix")]
pub mod matrix;

use crate::SanitizerConfig;

// Diddy patch: bounds on what is built from one string (#870). A parser opens the open
// formatting tags again in every paragraph, so `<b a=1><b a=2>…<p>x<p>x…` grows with tags ×
// paragraphs: 35 KB of it took 2.6 GB.

/// The weight of all elements after which nothing more is parsed. An element weighs about what
/// its start tag takes in the source, so only repetition by the parser makes a tree heavier than
/// its source: a full event (64 KiB) stays far below. It bounds the attributes written out again
/// on serialization and the depth as well.
const MAX_WEIGHT: usize = 128 << 10;

/// How much of the source is fed to the tokenizer per call. Normal Matrix events (up to
/// 64 KiB) go in one piece; larger inputs are split so token streams without tags (such as
/// repeated comments) also stop promptly once `MAX_WEIGHT` is reached.
const CHUNK: usize = 64 << 10;

/// No event is this long, even with every character escaped. Some work of the parser grows with
/// the square of the source and creates no element (many attributes on one tag, end tags that
/// match nothing), which the weight does not see.
const MAX_SOURCE: usize = 512 << 10;

/// An HTML fragment.
///
/// To get the serialized HTML, use its `Display` implementation. Due to the fact that the HTML is
/// parsed, note that malformed HTML and comments will be stripped from the output.
#[derive(Debug)]
pub struct Html {
    document: NodeRef,
    // Diddy patch: see `MAX_WEIGHT`.
    weight: Cell<usize>,
}

impl Html {
    /// Construct a new `Html` by parsing the given string.
    ///
    /// This is infallible, any error encountered while parsing the HTML is logged with
    /// `tracing::debug!`.
    ///
    /// Diddy patch: what would make an abusively large tree is cut off; what was parsed up to
    /// there is kept, the rest is dropped.
    pub fn parse(string: &str) -> Self {
        let sink = Self::default();
        // Diddy patch: the tokenizer would drop a U+FEFF at the start of every feed call, not
        // only of the first, so the byte order mark is removed here.
        let string = string.strip_prefix('\u{feff}').unwrap_or(string);
        let context_elem =
            create_element(&sink, QualName::new(None, ns!(html), local_name!("div")), Vec::new());
        let tree_builder =
            TreeBuilder::new_for_fragment(sink, context_elem, None, TreeBuilderOpts::default());
        let tokenizer_opts = TokenizerOpts {
            discard_bom: false,
            initial_state: Some(tree_builder.tokenizer_state_for_context_elem(true)),
            ..TokenizerOpts::default()
        };
        let tokenizer = Tokenizer::new(
            BoundedTokenSink { builder: tree_builder, finishing: Cell::new(false) },
            tokenizer_opts,
        );
        let input_buffer = BufferQueue::default();

        // Diddy patch: feed up to `MAX_SOURCE` in `CHUNK` pieces and stop as soon as the element
        // weight exceeds `MAX_WEIGHT` (see `BoundedTokenSink`).
        let mut rest = &string[..string.floor_char_boundary(MAX_SOURCE)];
        while !rest.is_empty() && tokenizer.sink.builder.sink.weight.get() <= MAX_WEIGHT {
            let (chunk, after) = rest.split_at(rest.ceil_char_boundary(CHUNK.min(rest.len())));
            input_buffer.push_back(chunk.into());
            loop {
                let result = tokenizer.feed(&input_buffer);
                if tokenizer.sink.builder.sink.weight.get() > MAX_WEIGHT
                    || matches!(result, TokenizerResult::Done)
                {
                    break;
                }
            }
            rest = after;
        }

        if tokenizer.sink.builder.sink.weight.get() <= MAX_WEIGHT {
            tokenizer.sink.finishing.set(true);
            tokenizer.end();
        } else {
            tokenizer.sink.builder.end();
        }
        tokenizer.sink.builder.sink.finish()
    }

    /// Sanitize this HTML according to the Matrix specification.
    ///
    /// This is equivalent to calling [`Self::sanitize_with()`] with a `config` value of
    /// `SanitizerConfig::compat().remove_reply_fallback()`.
    pub fn sanitize(&self) {
        let config = SanitizerConfig::compat().remove_reply_fallback();
        self.sanitize_with(&config);
    }

    /// Sanitize this HTML according to the given configuration.
    pub fn sanitize_with(&self, config: &SanitizerConfig) {
        config.clean(self);
    }

    /// Get the root node of the HTML.
    fn root(&self) -> NodeRef {
        self.document.first_child().expect("html should always have a root node")
    }

    /// Whether the root node of the HTML has children.
    pub fn has_children(&self) -> bool {
        self.root().has_children()
    }

    /// The first child node of the root node of the HTML.
    ///
    /// Returns `None` if the root node has no children.
    pub fn first_child(&self) -> Option<NodeRef> {
        self.root().first_child()
    }

    /// The last child node of the root node of the HTML .
    ///
    /// Returns `None` if the root node has no children.
    pub fn last_child(&self) -> Option<NodeRef> {
        self.root().last_child()
    }

    /// Iterate through the children of the root node of the HTML.
    pub fn children(&self) -> Children {
        Children::new(self.first_child())
    }
}

impl Default for Html {
    fn default() -> Self {
        Self { document: NodeRef::new(NodeData::Document), weight: Cell::new(0) }
    }
}

// Diddy patch: wraps `TreeBuilder` so the tokenizer stops as soon as the element weight exceeds
// `MAX_WEIGHT`, avoiding the 8-byte chunking overhead while keeping the per-token bound even
// tighter (at most one formatting-element reconstruction past the limit).
struct BoundedTokenSink {
    builder: TreeBuilder<NodeRef, Html>,
    finishing: Cell<bool>,
}

impl TokenSink for BoundedTokenSink {
    type Handle = NodeRef;

    fn process_token(&self, token: Token, line_number: u64) -> TokenSinkResult<Self::Handle> {
        if self.builder.sink.weight.get() > MAX_WEIGHT {
            return match token {
                // Only tag tokens accept non-Continue results in html5ever's tokenizer;
                // returning EncodingIndicator suspends `Tokenizer::feed` immediately.
                Token::TagToken(_) if !self.finishing.get() => {
                    TokenSinkResult::EncodingIndicator(StrTendril::new())
                }
                _ => TokenSinkResult::Continue,
            };
        }

        let is_tag = matches!(token, Token::TagToken(_));
        let result = self.builder.process_token(token, line_number);
        if is_tag && !self.finishing.get() && self.builder.sink.weight.get() > MAX_WEIGHT {
            return TokenSinkResult::EncodingIndicator(StrTendril::new());
        }
        result
    }

    fn end(&self) {
        self.builder.end();
    }

    fn adjusted_current_node_present_but_not_in_html_namespace(&self) -> bool {
        self.builder.adjusted_current_node_present_but_not_in_html_namespace()
    }
}

impl TreeSink for Html {
    type Handle = NodeRef;
    type Output = Self;
    type ElemName<'a> = html5ever::ExpandedName<'a>;

    fn finish(self) -> Self::Output {
        self
    }

    fn parse_error(&self, msg: std::borrow::Cow<'static, str>) {
        debug!("HTML parse error: {msg}");
    }

    fn get_document(&self) -> Self::Handle {
        self.document.clone()
    }

    fn elem_name<'a>(&'a self, target: &'a Self::Handle) -> html5ever::ExpandedName<'a> {
        target.as_element().expect("not an element").name.expanded()
    }

    fn create_element(
        &self,
        name: QualName,
        attrs: Vec<Attribute>,
        _flags: html5ever::tree_builder::ElementFlags,
    ) -> Self::Handle {
        // Diddy patch: see `MAX_WEIGHT`.
        let weight = attrs.iter().fold(name.local.len() + 3, |sum, attr| {
            sum + attr.name.local.len() + attr.value.len() + 1
        });
        self.weight.set(self.weight.get().saturating_add(weight));

        NodeRef::new(NodeData::Element(ElementData {
            name,
            attrs: RefCell::new(attrs.into_iter().collect()),
        }))
    }

    fn create_comment(&self, _text: StrTendril) -> Self::Handle {
        // Diddy patch: comments are nodes too; `<!>` makes one.
        self.weight.set(self.weight.get().saturating_add(3));
        NodeRef::new(NodeData::Other)
    }

    fn create_pi(&self, _target: StrTendril, _data: StrTendril) -> Self::Handle {
        NodeRef::new(NodeData::Other)
    }

    fn append(&self, parent: &Self::Handle, child: NodeOrText<Self::Handle>) {
        match child {
            NodeOrText::AppendNode(node) => parent.append_child(node),
            NodeOrText::AppendText(text) => {
                // If the previous sibling is also text, add this text to it.
                if let Some(prev_text) =
                    parent.last_child().as_ref().and_then(|sibling| sibling.as_text())
                {
                    prev_text.borrow_mut().push_tendril(&text);
                } else {
                    let node = NodeRef::new(NodeData::Text(text.into()));
                    parent.append_child(node);
                }
            }
        }
    }

    fn append_based_on_parent_node(
        &self,
        element: &Self::Handle,
        prev_element: &Self::Handle,
        child: NodeOrText<Self::Handle>,
    ) {
        if element.0.parent().is_some() {
            self.append_before_sibling(element, child);
        } else {
            self.append(prev_element, child);
        }
    }

    fn append_doctype_to_document(
        &self,
        _name: StrTendril,
        _public_id: StrTendril,
        _system_id: StrTendril,
    ) {
    }

    fn get_template_contents(&self, target: &Self::Handle) -> Self::Handle {
        target.clone()
    }

    fn same_node(&self, x: &Self::Handle, y: &Self::Handle) -> bool {
        Rc::ptr_eq(&x.0, &y.0)
    }

    fn set_quirks_mode(&self, _mode: html5ever::tree_builder::QuirksMode) {}

    fn append_before_sibling(&self, sibling: &Self::Handle, new_node: NodeOrText<Self::Handle>) {
        match new_node {
            NodeOrText::AppendNode(node) => node.insert_before_sibling(sibling),
            NodeOrText::AppendText(text) => {
                // If the previous sibling is also text, add this text to it.
                if let Some(prev_text) =
                    sibling.prev_sibling().as_ref().and_then(|prev_sibling| prev_sibling.as_text())
                {
                    prev_text.borrow_mut().push_tendril(&text);
                } else {
                    let node = NodeRef::new(NodeData::Text(text.into()));
                    node.insert_before_sibling(sibling);
                }
            }
        }
    }

    fn add_attrs_if_missing(&self, target: &Self::Handle, attrs: Vec<Attribute>) {
        let element = target.as_element().unwrap();
        element.attrs.borrow_mut().extend(attrs);
    }

    fn remove_from_parent(&self, target: &Self::Handle) {
        target.detach();
    }

    fn reparent_children(&self, node: &Self::Handle, new_parent: &Self::Handle) {
        node.move_children_to(new_parent);
    }
}

impl Serialize for Html {
    fn serialize<S>(&self, serializer: &mut S, traversal_scope: TraversalScope) -> io::Result<()>
    where
        S: Serializer,
    {
        match traversal_scope {
            TraversalScope::IncludeNode => {
                for child in self.children() {
                    child.serialize(serializer)?;
                }

                Ok(())
            }
            TraversalScope::ChildrenOnly(_) => Ok(()),
        }
    }
}

impl fmt::Display for Html {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut u8_vec = Vec::new();
        serialize(
            &mut u8_vec,
            self,
            SerializeOpts { traversal_scope: TraversalScope::IncludeNode, ..Default::default() },
        )
        .unwrap();

        f.write_str(&String::from_utf8(u8_vec).unwrap())?;

        Ok(())
    }
}

// Diddy patch: intrusive doubly-linked tree links make sibling traversal, `Children`,
// `detach`, `append_child`, and `insert_before_sibling` O(1) instead of O(K) linear scans
// and `Vec` shifts, and remove the per-element `Vec` allocation.
/// An HTML node.
#[non_exhaustive]
struct Node {
    parent: Cell<Option<Weak<Node>>>,
    prev_sibling: Cell<Option<Weak<Node>>>,
    next_sibling: Cell<Option<NodeRef>>,
    first_child: Cell<Option<NodeRef>>,
    last_child: Cell<Option<Weak<Node>>>,
    data: NodeData,
}

impl Node {
    /// Constructs a new `Node` with the given data.
    fn new(data: NodeData) -> Self {
        Self {
            parent: Cell::new(None),
            prev_sibling: Cell::new(None),
            next_sibling: Cell::new(None),
            first_child: Cell::new(None),
            last_child: Cell::new(None),
            data,
        }
    }

    fn upgrade_weak(cell: &Cell<Option<Weak<Node>>>) -> Option<NodeRef> {
        let weak = cell.take();
        let upgraded = weak.as_ref().and_then(Weak::upgrade).map(NodeRef);
        cell.set(weak);
        upgraded
    }

    fn clone_node_ref(cell: &Cell<Option<NodeRef>>) -> Option<NodeRef> {
        let node = cell.take();
        let cloned = node.clone();
        cell.set(node);
        cloned
    }

    fn is_some_node_ref(cell: &Cell<Option<NodeRef>>) -> bool {
        let node = cell.take();
        let some = node.is_some();
        cell.set(node);
        some
    }

    /// Returns the data of this `Node` if it is an Element (aka an HTML tag).
    fn as_element(&self) -> Option<&ElementData> {
        as_variant!(&self.data, NodeData::Element)
    }

    /// Returns the text content of this `Node`, if it is a `NodeData::Text`.
    fn as_text(&self) -> Option<&RefCell<StrTendril>> {
        as_variant!(&self.data, NodeData::Text)
    }

    /// Whether this is the root node of the HTML document.
    fn is_root(&self) -> bool {
        // The root node is the `html` element.
        matches!(&self.data, NodeData::Element(element_data) if element_data.name.local.as_bytes() == b"html")
    }

    /// The parent of this node, if any.
    fn parent(&self) -> Option<NodeRef> {
        Self::upgrade_weak(&self.parent)
    }
}

impl fmt::Debug for Node {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        struct ChildrenDebug<'a>(&'a Cell<Option<NodeRef>>);

        impl fmt::Debug for ChildrenDebug<'_> {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                let mut list = f.debug_list();
                let mut cursor = Node::clone_node_ref(self.0);
                while let Some(child) = cursor {
                    list.entry(&child);
                    cursor = child.next_sibling();
                }
                list.finish()
            }
        }

        f.debug_struct("Node")
            .field("data", &self.data)
            .field("children", &ChildrenDebug(&self.first_child))
            .finish()
    }
}

// Diddy patch: a tree can be deeper or wider than a thread's stack, so its nodes are freed in
// a loop instead of recursively through `first_child` or `next_sibling`.
impl Drop for Node {
    fn drop(&mut self) {
        self.last_child.take();
        let mut children = Vec::new();
        if let Some(first) = self.first_child.take() {
            children.push(first);
        }
        while let Some(mut node) = children.pop() {
            loop {
                // Siblings belong to the dropping parent, so unlink them even when an external
                // handle keeps `node` (and its own subtree) alive.
                let next = node.0.next_sibling.take();
                node.0.prev_sibling.take();
                node.0.parent.take();
                if let Some(inner) = Rc::into_inner(node.0) {
                    inner.last_child.take();
                    if let Some(first) = inner.first_child.take() {
                        children.push(first);
                    }
                }
                match next {
                    Some(next) => node = next,
                    None => break,
                }
            }
        }
    }
}

/// The data of a `Node`.
#[derive(Debug, Clone)]
#[allow(clippy::exhaustive_enums)]
pub enum NodeData {
    /// The root node of the `Html`.
    Document,

    /// A text node.
    Text(RefCell<StrTendril>),

    /// An HTML element (aka a tag).
    Element(ElementData),

    /// Other types (comment, processing instruction, …).
    Other,
}

/// The data of an HTML element.
#[derive(Debug, Clone)]
#[allow(clippy::exhaustive_structs)]
pub struct ElementData {
    /// The qualified name of the element.
    pub name: QualName,

    /// The attributes of the element.
    pub attrs: RefCell<BTreeSet<Attribute>>,
}

impl ElementData {
    /// Convert this element data to typed data as [suggested by the Matrix Specification][spec].
    ///
    /// [spec]: https://spec.matrix.org/v1.19/client-server-api/#mroommessage-msgtypes
    #[cfg(feature = "matrix")]
    pub fn to_matrix(&self) -> matrix::MatrixElementData {
        matrix::MatrixElementData::parse(&self.name, &self.attrs.borrow())
    }
}

/// A reference to an HTML node.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct NodeRef(Rc<Node>);

impl NodeRef {
    /// Constructs a new `NodeRef` with the given data.
    fn new(data: NodeData) -> Self {
        Self(Node::new(data).into())
    }

    /// Detach this node from the tree, if it has a parent.
    pub(crate) fn detach(&self) {
        let parent = self.0.parent.take().and_then(|p| p.upgrade());
        let prev = self.0.prev_sibling.take().and_then(|p| p.upgrade());
        let next = self.0.next_sibling.take();

        match (prev, next) {
            (Some(prev), Some(next)) => {
                next.0.prev_sibling.set(Some(Rc::downgrade(&prev)));
                prev.next_sibling.set(Some(next));
            }
            (Some(prev), None) => {
                prev.next_sibling.set(None);
                if let Some(parent) = parent {
                    parent.last_child.set(Some(Rc::downgrade(&prev)));
                }
            }
            (None, Some(next)) => {
                next.0.prev_sibling.set(None);
                if let Some(parent) = parent {
                    parent.first_child.set(Some(next));
                }
            }
            (None, None) => {
                if let Some(parent) = parent {
                    parent.first_child.set(None);
                    parent.last_child.set(None);
                }
            }
        }
    }

    /// Append the given child node to this node.
    ///
    /// The child node is detached from its previous position.
    fn append_child(&self, child: NodeRef) {
        assert!(!Rc::ptr_eq(&self.0, &child.0), "cannot append a node to itself");
        child.detach();

        child.0.parent.set(Some(Rc::downgrade(&self.0)));
        let old_last = self.0.last_child.replace(Some(Rc::downgrade(&child.0)));
        if let Some(old_last) = old_last.and_then(|last| last.upgrade()) {
            child.0.prev_sibling.set(Some(Rc::downgrade(&old_last)));
            old_last.next_sibling.set(Some(child));
        } else {
            self.0.first_child.set(Some(child));
        }
    }

    /// Move all children of `self` to the end of `new_parent`'s children.
    fn move_children_to(&self, new_parent: &NodeRef) {
        if Rc::ptr_eq(&self.0, &new_parent.0) {
            return;
        }
        let Some(first) = self.0.first_child.take() else {
            return;
        };
        let last = self.0.last_child.take();

        let mut cursor = Some(first.clone());
        while let Some(child) = cursor {
            child.0.parent.set(Some(Rc::downgrade(&new_parent.0)));
            cursor = child.next_sibling();
        }

        let old_last = new_parent.0.last_child.replace(last);
        if let Some(old_last) = old_last.and_then(|l| l.upgrade()) {
            first.0.prev_sibling.set(Some(Rc::downgrade(&old_last)));
            old_last.next_sibling.set(Some(first));
        } else {
            new_parent.0.first_child.set(Some(first));
        }
    }

    /// Insert this node before the given sibling.
    ///
    /// This node is detached from its previous position.
    pub(crate) fn insert_before_sibling(&self, sibling: &NodeRef) {
        self.detach();

        let parent = sibling.0.parent().expect("sibling should have parent");
        self.0.parent.set(Some(Rc::downgrade(&parent.0)));
        self.0.next_sibling.set(Some(sibling.clone()));

        let prev = sibling.0.prev_sibling.replace(Some(Rc::downgrade(&self.0)));
        if let Some(prev) = prev.and_then(|p| p.upgrade()) {
            self.0.prev_sibling.set(Some(Rc::downgrade(&prev)));
            prev.next_sibling.set(Some(self.clone()));
        } else {
            parent.0.first_child.set(Some(self.clone()));
        }
    }

    /// Constructs a new element `NodeRef` with the same data as this one, but with a different
    /// element name and use it to replace this one in the parent.
    ///
    /// Panics if this node is not in the tree and is not an element node.
    pub(crate) fn replace_with_element_name(self, name: LocalName) -> NodeRef {
        let mut element_data = self.as_element().unwrap().clone();
        element_data.name.local = name;

        let new_node = NodeRef::new(NodeData::Element(element_data));

        self.move_children_to(&new_node);

        new_node.insert_before_sibling(&self);
        self.detach();

        new_node
    }

    /// The data of the node.
    pub fn data(&self) -> &NodeData {
        &self.0.data
    }

    /// Returns the data of this `Node` if it is an Element (aka an HTML tag).
    pub fn as_element(&self) -> Option<&ElementData> {
        self.0.as_element()
    }

    /// Returns the text content of this `Node`, if it is a `NodeData::Text`.
    pub fn as_text(&self) -> Option<&RefCell<StrTendril>> {
        self.0.as_text()
    }

    /// The parent node of this node.
    ///
    /// Returns `None` if the parent is the root node.
    pub fn parent(&self) -> Option<NodeRef> {
        let parent = self.0.parent()?;

        // We don't want users to be able to navigate to the root.
        if parent.0.is_root() {
            return None;
        }

        Some(parent)
    }

    /// The next sibling node of this node.
    ///
    /// Returns `None` if this is the last of its siblings.
    pub fn next_sibling(&self) -> Option<NodeRef> {
        Node::clone_node_ref(&self.0.next_sibling)
    }

    /// The previous sibling node of this node.
    ///
    /// Returns `None` if this is the first of its siblings.
    pub fn prev_sibling(&self) -> Option<NodeRef> {
        Node::upgrade_weak(&self.0.prev_sibling)
    }

    /// Whether this node has children.
    pub fn has_children(&self) -> bool {
        Node::is_some_node_ref(&self.0.first_child)
    }

    /// The first child node of this node.
    ///
    /// Returns `None` if this node has no children.
    pub fn first_child(&self) -> Option<NodeRef> {
        Node::clone_node_ref(&self.0.first_child)
    }

    /// The last child node of this node.
    ///
    /// Returns `None` if this node has no children.
    pub fn last_child(&self) -> Option<NodeRef> {
        Node::upgrade_weak(&self.0.last_child)
    }

    /// Get an iterator through the children of this node.
    pub fn children(&self) -> Children {
        Children::new(self.first_child())
    }

    pub(crate) fn serialize<S>(&self, serializer: &mut S) -> io::Result<()>
    where
        S: Serializer,
    {
        match self.data() {
            NodeData::Element(data) => {
                serializer.start_elem(
                    data.name.clone(),
                    data.attrs.borrow().iter().map(|attr| (&attr.name, &*attr.value)),
                )?;

                for child in self.children() {
                    child.serialize(serializer)?;
                }

                serializer.end_elem(data.name.clone())?;

                Ok(())
            }
            NodeData::Document => {
                for child in self.children() {
                    child.serialize(serializer)?;
                }

                Ok(())
            }
            NodeData::Text(text) => serializer.write_text(&text.borrow()),
            _ => Ok(()),
        }
    }
}

/// An iterator through the children of a node.
///
/// Can be constructed with [`Html::children()`] or [`NodeRef::children()`].
#[derive(Debug, Clone)]
pub struct Children {
    next: Option<NodeRef>,
}

impl Children {
    /// Construct a `Children` starting from the given node.
    fn new(start_node: Option<NodeRef>) -> Self {
        Self { next: start_node }
    }
}

impl Iterator for Children {
    type Item = NodeRef;

    fn next(&mut self) -> Option<Self::Item> {
        let next = self.next.take()?;
        self.next = next.next_sibling();
        Some(next)
    }
}

impl FusedIterator for Children {}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use super::{CHUNK, Html, MAX_SOURCE, MAX_WEIGHT, NodeData, NodeRef, SanitizerConfig};
    use html5ever::{
        LocalName, ParseOpts, QualName, local_name, ns, parse_fragment, tendril::TendrilSink,
    };

    // Diddy patch: tests of the bounds.

    /// The number of nodes and the depth of the tree, without recursion.
    fn size(html: &Html) -> (usize, usize) {
        let (mut nodes, mut depth) = (0, 0);
        let mut open: Vec<(NodeRef, usize)> =
            html.root().children().map(|child| (child, 1)).collect();
        while let Some((node, level)) = open.pop() {
            nodes += 1;
            depth = depth.max(level);
            open.extend(node.children().map(|child| (child, level + 1)));
        }
        (nodes, depth)
    }

    fn has_element(html: &Html, name: &str) -> bool {
        let mut open = vec![html.root()];
        while let Some(node) = open.pop() {
            if node.as_element().is_some_and(|element| &*element.name.local == name) {
                return true;
            }
            open.extend(node.children());
        }
        false
    }

    fn amplifying(tags: usize, paragraphs: usize) -> String {
        // Opened in a paragraph: the next one closes them, and everything after opens them again.
        let mut html = String::from("<p>");
        html.extend((0..tags).map(|i| format!("<b a={i}>")));
        html.push_str(&"<p>x".repeat(paragraphs));
        html
    }

    #[test]
    fn formatting_tags_times_paragraphs_stay_bounded() {
        // 35 KB and a full event.
        for (tags, paragraphs) in [(2_000, 4_900), (4_000, 7_000), (7_000, 3_000)] {
            let html = Html::parse(&amplifying(tags, paragraphs));
            assert!(html.weight.get() > MAX_WEIGHT, "the case must reach the limit");
            assert!(html.weight.get() < 512 << 10, "{}", html.weight.get());
            assert!(size(&html).0 < 100_000, "{:?}", size(&html));
        }
    }

    #[test]
    fn a_long_attribute_is_not_repeated_without_end() {
        let html = format!("<p><a href='{}'>{}", "h".repeat(32 << 10), "<p>x".repeat(8_000));
        assert!(Html::parse(&html).to_string().len() < 512 << 10);
    }

    #[test]
    fn oversized_sources_are_cut_and_freed_on_a_small_stack() {
        std::thread::Builder::new()
            .stack_size(128 << 10)
            .spawn(|| {
                for open in ["<b>", "<blockquote>", "<x>", "<!>"] {
                    let html = Html::parse(&open.repeat(10_000_000 / open.len()));
                    assert!(size(&html).0 <= MAX_WEIGHT / 3 + 100, "{open}");
                }
                let text = Html::parse(&"a".repeat(2 * MAX_SOURCE));
                assert_eq!(text.to_string().len(), MAX_SOURCE);
            })
            .expect("a thread")
            .join()
            .expect("no panic");
    }

    #[test]
    fn a_full_event_is_parsed_whole() {
        for open in ["<br>", "<b>", "<p>word <em>more</em></p>", "<li a b c>"] {
            let count = (64 << 10) / open.len();
            let html = Html::parse(&format!("{}<i>end</i>", open.repeat(count)));
            // Not serialized: that recurses, which only sanitized trees are shallow enough for.
            assert!(has_element(&html, "i"), "{open}");
        }
    }

    #[test]
    fn pieces_give_the_tree_of_the_whole_source() {
        let whole = |source: &str| {
            parse_fragment(
                Html::default(),
                ParseOpts::default(),
                QualName::new(None, ns!(html), local_name!("div")),
                Vec::new(),
                true,
            )
            .one(source)
            .to_string()
        };
        let source = "<p>Fußgänger &amp; &notanentity; &#x1F600; &nbsp;\r\nzwei\rdrei\u{feff}vier\
            </p><pre>\n\ncode &lt;x&gt;\n</pre><table><tr><td>a</td></tr>lost</table>\
            <a href=\"https://matrix.to/#/@a:b.c\" title='&quot;q&quot;'>A</a><b><i>mis</b>nested</i>\
            <!-- comment --><br/><img src=mxc://a/b alt=\"x y\" data-mx-emoticon>😀<span data-mx-spoiler>s";
        // Every offset of every piece boundary.
        for offset in 0..16 {
            let source = format!("{}{source}", "y".repeat(offset));
            assert_eq!(Html::parse(&source).to_string(), whole(&source), "{offset}");
        }
        // A U+FEFF that starts a piece stays: only one that starts the source is a mark.
        let bom = format!("\u{feff}<p>x{}</p>", "\u{feff}".repeat(20));
        assert_eq!(Html::parse(&bom).to_string(), whole(&bom));
    }

    #[test]
    fn sanity() {
        let html = "\
            <h1>Title</h1>\
            <div>\
                <p>This is some <em>text</em></p>\
            </div>\
        ";
        assert_eq!(Html::parse(html).to_string(), html);

        assert_eq!(Html::parse("").to_string(), "");
    }

    fn assert_tree_links(parent: &NodeRef) {
        let children: Vec<NodeRef> = parent.children().collect();
        assert_eq!(parent.has_children(), !children.is_empty());
        match (children.first(), parent.first_child()) {
            (Some(a), Some(b)) => assert!(Rc::ptr_eq(&a.0, &b.0)),
            (None, None) => {}
            _ => panic!("first_child mismatch"),
        }
        match (children.last(), parent.last_child()) {
            (Some(a), Some(b)) => assert!(Rc::ptr_eq(&a.0, &b.0)),
            (None, None) => {}
            _ => panic!("last_child mismatch"),
        }
        for (i, child) in children.iter().enumerate() {
            assert!(Rc::ptr_eq(&child.0.parent().unwrap().0, &parent.0));
            if i == 0 {
                assert!(child.prev_sibling().is_none());
            } else {
                assert!(Rc::ptr_eq(&child.prev_sibling().unwrap().0, &children[i - 1].0));
            }
            if i + 1 == children.len() {
                assert!(child.next_sibling().is_none());
            } else {
                assert!(Rc::ptr_eq(&child.next_sibling().unwrap().0, &children[i + 1].0));
            }
            assert_tree_links(child);
        }
    }

    #[test]
    fn children_iteration_with_mutations_preserves_links() {
        let html = Html::parse(
            "<p><a id=1>1</a><b id=2><i>2a</i><u>2b</u></b><c id=3>3</c><d id=4>4</d></p>",
        );
        let p = html.first_child().unwrap();
        assert_tree_links(&p);

        // Mutate during iteration: detach first, unwrap second, replace third, insert before fourth.
        let mut seen = Vec::new();
        for child in p.children() {
            let name = child.as_element().unwrap().name.local.to_string();
            seen.push(name.clone());
            match name.as_str() {
                "a" => child.detach(),
                "b" => {
                    for grand in child.children() {
                        grand.insert_before_sibling(&child);
                    }
                    child.detach();
                }
                "c" => {
                    child.replace_with_element_name(LocalName::from("span"));
                }
                "d" => {
                    let marker = NodeRef::new(NodeData::Text(RefCell::new("!".into())));
                    marker.insert_before_sibling(&child);
                }
                _ => {}
            }
        }
        assert_eq!(seen, ["a", "b", "c", "d"]);
        assert_tree_links(&p);
        assert_eq!(
            html.to_string(),
            "<p><i>2a</i><u>2b</u><span id=\"3\">3</span>!<d id=\"4\">4</d></p>"
        );
        // Debug formatting must walk children without panicking or recursing through parents.
        assert!(format!("{html:?}").contains("2a"));
    }

    #[test]
    fn external_node_ref_survives_parent_drop_without_retaining_siblings() {
        let html = Html::parse("<p><span>a</span><span><b>b</b></span><span>c</span></p>");
        let p = html.first_child().unwrap();
        let first = p.first_child().unwrap();
        let middle = first.next_sibling().unwrap();
        let last = middle.next_sibling().unwrap();
        let weak_first = Rc::downgrade(&first.0);
        let weak_last = Rc::downgrade(&last.0);
        drop((first, last, p, html));

        assert!(weak_first.upgrade().is_none(), "previous sibling must be freed");
        assert!(weak_last.upgrade().is_none(), "next sibling must be freed");
        assert!(middle.parent().is_none());
        assert!(middle.prev_sibling().is_none());
        assert!(middle.next_sibling().is_none());
        let inner = middle.first_child().expect("kept node subtree remains intact");
        assert_eq!(&*inner.as_element().unwrap().name.local, "b");
    }

    #[test]
    fn wide_tree_is_freed_on_a_small_stack() {
        std::thread::Builder::new()
            .stack_size(128 << 10)
            .spawn(|| {
                let wide = format!("<p>{}</p>", "<span>a</span>".repeat(8_000));
                let html = Html::parse(&wide);
                assert_eq!(html.first_child().unwrap().children().count(), 8_000);
                drop(html);
            })
            .expect("a thread")
            .join()
            .expect("no panic");
    }

    #[test]
    fn sanitizer_ignore_unwraps_children_in_order() {
        let compat = SanitizerConfig::compat();

        let nested = Html::parse("<p>0<custom>1<x>2<b>3</b>4</x>5</custom>6</p>");
        nested.sanitize_with(&compat);
        assert_tree_links(&nested.root());
        assert_eq!(nested.to_string(), "<p>012<b>3</b>456</p>");

        let mut source = String::new();
        let mut expected = String::new();
        for i in 0..4_000 {
            source.push_str(&format!("<section>{i}</section>"));
            expected.push_str(&format!("{i}"));
        }

        let wide = Html::parse(&source);
        wide.sanitize_with(&compat);
        assert_tree_links(&wide.root());
        assert_eq!(wide.to_string(), expected);

        let ignore_div = SanitizerConfig::compat().ignore_elements(["div"]);
        let divs = Html::parse(&"<div>a</div>".repeat(4_000));
        divs.sanitize_with(&ignore_div);
        assert_tree_links(&divs.root());
        assert_eq!(divs.to_string(), "a".repeat(4_000));
    }

    #[test]
    fn sanitizer_replace_preserves_children_and_order() {
        let compat = SanitizerConfig::compat();
        let html = Html::parse(
            "<p><font color=\"#f00\"><span>1</span><span>2</span></font><strike>3</strike></p>",
        );
        html.sanitize_with(&compat);
        assert_tree_links(&html.root());
        assert_eq!(
            html.to_string(),
            "<p><span data-mx-color=\"#f00\"><span>1</span><span>2</span></span><s>3</s></p>"
        );
    }

    #[test]
    fn chunk_boundary_foster_parenting_and_scripts_match_whole_parse() {
        let whole = |source: &str| {
            parse_fragment(
                Html::default(),
                ParseOpts::default(),
                QualName::new(None, ns!(html), local_name!("div")),
                Vec::new(),
                true,
            )
            .one(source)
            .to_string()
        };

        // Multi-byte UTF-8 and U+FEFF straddling `CHUNK`, plus `<script>` and foster parenting.
        let prefix = "x".repeat(CHUNK - 2);
        let source = format!(
            "\u{feff}<p>{prefix}😀\u{feff}</p>\
             <script>var a = 1 < 2;</script>\
             <table><span>a</span><span>b</span><tr><td>c</td></tr></table>\
             <p>tail</p>"
        );
        assert_eq!(Html::parse(&source).to_string(), whole(&source));
    }
}
