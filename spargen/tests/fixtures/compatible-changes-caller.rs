//! Calls written against `compatible-changes.yaml`. The test compiles this file against the client
//! generated from that contract and, unchanged, against the client of every compatible change to it.

use widgets::{
    builders::DimensionsBuilder, types, BlockingClient, Client, Error, GetWidgetResponse,
    ListWidgetsError,
};

fn new_widget() -> Result<types::NewWidget, widgets::BuildError> {
    let parent = types::NewWidget::builder()
        .name("case".to_owned())
        .finish(types::Finish::Gloss)
        .build()?;
    types::NewWidget::builder()
        .name("gear".to_owned())
        .finish(types::Finish::Matte)
        .dimensions(types::Dimensions::builder().width(1).build()?)
        .parent(parent)
        .build()
}

pub async fn call(client: &Client) -> Result<(), Box<dyn std::error::Error>> {
    client.list_widgets().send().await.map_err(describe)?;
    let listed = client
        .list_widgets()
        .limit(10)
        .send()
        .await
        .map_err(describe)?;
    for widget in listed.into_inner() {
        let _: &str = &widget.name;
        let size = match widget.shape {
            types::Shape::Circle(circle) => circle.radius,
            types::Shape::Square(square) => square.side,
            _ => 0,
        };
        let _ = (size, matches!(widget.status, types::Status::Active));
    }

    let created = client.create_widget().body(&new_widget()?).send().await?;
    let headers = widgets::CreateWidgetStatus201Headers::from_response(&created)?;
    let _: String = headers.location;

    let found = client.get_widget("w-1".to_owned()).send().await?;
    match found.into_inner() {
        GetWidgetResponse::Status200(widget) => drop(widget.id),
        GetWidgetResponse::Status202 => {}
        _ => {}
    }

    client
        .delete_widget("w-1".to_owned())
        .expected_version(3)
        .idempotency_key("key-1".to_owned())
        .send()
        .await?;

    client.retire_widget("w-1".to_owned()).send().await?;

    let path = widgets::ReplacePartPath {
        widget_id: "w-1".to_owned(),
        part_id: "p-1".to_owned(),
    };
    let square = DimensionsBuilder::default().width(2);
    let dimensions = square.clone().height(3).build()?;
    client.replace_part(path).body(&dimensions).send().await?;
    Ok(())
}

pub fn call_blocking(client: &BlockingClient) -> Result<(), Box<dyn std::error::Error>> {
    client.list_widgets().limit(10).send().map_err(describe)?;
    client.create_widget().body(&new_widget()?).send()?;
    client.get_widget("w-1".to_owned()).send()?;
    client
        .delete_widget("w-1".to_owned())
        .expected_version(3)
        .idempotency_key("key-1".to_owned())
        .send()?;
    Ok(())
}

fn describe(error: Error<ListWidgetsError>) -> String {
    match error {
        Error::Api(response) => match response.into_inner() {
            ListWidgetsError::Status400(problem) => problem.title,
            ListWidgetsError::Status404 => "missing".to_owned(),
            _ => "another documented status".to_owned(),
        },
        other => format!("{other:?}"),
    }
}
