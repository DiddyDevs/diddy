use std::{
    cell::{Cell, RefCell},
    collections::BTreeSet,
    fmt, io,
    iter::FusedIterator,
    rc::{Rc, Weak},
};

use as_variant::as_variant;
use html5ever::{
    Attribute, LocalName, ParseOpts, QualName, local_name, ns, parse_fragment,
    serialize::{Serialize, SerializeOpts, Serializer, TraversalScope, serialize},
    tendril::{StrTendril, TendrilSink},
    tree_builder::{NodeOrText, TreeSink},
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

/// How much of the source the parser gets between two looks at the weight. A paragraph takes at
/// least four bytes (`<p>x`), so the tree overshoots by two repetitions of the open tags at most.
const PIECE: usize = 8;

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
        // Diddy patch: the tokenizer would drop a U+FEFF at the start of every piece, not only
        // of the first, so the byte order mark is removed here.
        let string = string.strip_prefix('\u{feff}').unwrap_or(string);
        let mut options = ParseOpts::default();
        options.tokenizer.discard_bom = false;
        let mut parser = parse_fragment(
            sink,
            options,
            QualName::new(None, ns!(html), local_name!("div")),
            Vec::new(),
            true,
        );
        // Diddy patch: in pieces, to stop when the tree gets too heavy.
        let mut rest = &string[..string.floor_char_boundary(MAX_SOURCE)];
        while !rest.is_empty() && parser.tokenizer.sink.sink.weight.get() <= MAX_WEIGHT {
            let (piece, after) = rest.split_at(rest.ceil_char_boundary(PIECE.min(rest.len())));
            parser.process(piece.into());
            rest = after;
        }
        parser.finish()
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
        if element.0.parent.borrow().is_some() {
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
        for child in node.0.children.take() {
            child.0.parent.take();
            new_parent.append_child(child);
        }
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

/// An HTML node.
#[derive(Debug)]
#[non_exhaustive]
struct Node {
    parent: RefCell<Option<Weak<Node>>>,
    children: RefCell<Vec<NodeRef>>,
    data: NodeData,
}

impl Node {
    /// Constructs a new `NodeRef` with the given data.
    fn new(data: NodeData) -> Self {
        Self { parent: Default::default(), children: Default::default(), data }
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
        self.parent.borrow().as_ref()?.upgrade().map(NodeRef)
    }
}

// Diddy patch: a tree can be deeper than a thread's stack, so its nodes are freed in a loop
// instead of each one by its parent.
impl Drop for Node {
    fn drop(&mut self) {
        let mut nodes = self.children.take();
        while let Some(node) = nodes.pop() {
            // Only when nobody else holds the node does it go, and its children with it.
            if let Some(node) = Rc::into_inner(node.0) {
                nodes.append(&mut node.children.borrow_mut());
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
        if let Some((parent, index)) = self.parent_and_index() {
            parent.0.children.borrow_mut().remove(index);
            self.0.parent.take();
        }
    }

    /// Append the given child node to this node.
    ///
    /// The child node is detached from its previous position.
    fn append_child(&self, child: NodeRef) {
        child.detach();

        child.0.parent.replace(Some(Rc::downgrade(&self.0)));
        self.0.children.borrow_mut().push(child);
    }

    /// If this node has a parent, get it and the node's position in the parent's children.
    fn parent_and_index(&self) -> Option<(NodeRef, usize)> {
        let parent = self.0.parent()?;
        let i = parent
            .0
            .children
            .borrow()
            .iter()
            .position(|child| Rc::ptr_eq(&child.0, &self.0))
            .expect("child should be in parent's children");
        Some((parent, i))
    }

    /// Insert this node before the given sibling.
    ///
    /// This node is detached from its previous position.
    pub(crate) fn insert_before_sibling(&self, sibling: &NodeRef) {
        self.detach();

        let (parent, index) = sibling.parent_and_index().expect("sibling should have parent");

        self.0.parent.replace(Some(Rc::downgrade(&parent.0)));
        parent.0.children.borrow_mut().insert(index, self.clone());
    }

    /// Constructs a new element `NodeRef` with the same data as this one, but with a different
    /// element name and use it to replace this one in the parent.
    ///
    /// Panics if this node is not in the tree and is not an element node.
    pub(crate) fn replace_with_element_name(self, name: LocalName) -> NodeRef {
        let mut element_data = self.as_element().unwrap().clone();
        element_data.name.local = name;

        let new_node = NodeRef::new(NodeData::Element(element_data));

        for child in self.children() {
            new_node.append_child(child);
        }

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
        let (parent, index) = self.parent_and_index()?;
        let index = index.checked_add(1)?;
        parent.0.children.borrow().get(index).cloned()
    }

    /// The previous sibling node of this node.
    ///
    /// Returns `None` if this is the first of its siblings.
    pub fn prev_sibling(&self) -> Option<NodeRef> {
        let (parent, index) = self.parent_and_index()?;
        let index = index.checked_sub(1)?;
        parent.0.children.borrow().get(index).cloned()
    }

    /// Whether this node has children.
    pub fn has_children(&self) -> bool {
        !self.0.children.borrow().is_empty()
    }

    /// The first child node of this node.
    ///
    /// Returns `None` if this node has no children.
    pub fn first_child(&self) -> Option<NodeRef> {
        self.0.children.borrow().first().cloned()
    }

    /// The last child node of this node.
    ///
    /// Returns `None` if this node has no children.
    pub fn last_child(&self) -> Option<NodeRef> {
        self.0.children.borrow().last().cloned()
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
    use super::{Html, MAX_SOURCE, MAX_WEIGHT, NodeRef};
    use html5ever::{ParseOpts, QualName, local_name, ns, parse_fragment, tendril::TendrilSink};

    // Diddy patch: tests of the bounds.

    /// The number of nodes and the depth of the tree, without recursion.
    fn size(html: &Html) -> (usize, usize) {
        let (mut nodes, mut depth) = (0, 0);
        let mut open: Vec<(NodeRef, usize)> =
            html.root().0.children.borrow().iter().map(|child| (child.clone(), 1)).collect();
        while let Some((node, level)) = open.pop() {
            nodes += 1;
            depth = depth.max(level);
            open.extend(node.0.children.borrow().iter().map(|child| (child.clone(), level + 1)));
        }
        (nodes, depth)
    }

    fn has_element(html: &Html, name: &str) -> bool {
        let mut open = vec![html.root()];
        while let Some(node) = open.pop() {
            if node.as_element().is_some_and(|element| &*element.name.local == name) {
                return true;
            }
            open.extend(node.0.children.borrow().iter().cloned());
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
}
